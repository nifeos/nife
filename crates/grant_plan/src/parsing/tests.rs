//! Tests of reading a line: tokens, quoting, builtins, `--mem`, and the words `argv` carries.

use crate::test_support::{WITH_DIRECTORY, plan};
use crate::*;
extern crate std;

/// Every listed builtin is one `parse` answers as a builtin, so a caller's catalog that keeps
/// clear of [`BUILTINS`] never holds a name a line could not run.
#[test]
fn every_listed_builtin_is_a_builtin() {
    for &b in BUILTINS {
        assert!(
            !matches!(parse(b), CommandLine::Run(_)),
            "{:?} is not a builtin",
            b
        );
    }
    assert!(
        matches!(parse(b"wc"), CommandLine::Run(_)),
        "the control: a program runs"
    );
}

/// The list is in byte order, so a shell can complete from it by a binary search.
#[test]
fn the_builtins_are_listed_in_byte_order() {
    assert!(BUILTINS.windows(2).all(|pair| pair[0] < pair[1]));
    assert!(BUILTINS.contains(&&b"vouch"[..]) && BUILTINS.contains(&&b"user"[..]));
}

/// A line that starts with `--mem` names no program: it answers `Run` with an empty name.
#[test]
fn a_line_of_only_a_memory_grant_names_no_program() {
    let CommandLine::Run(run) = parse(b"--mem 4") else {
        panic!("--mem is not a builtin");
    };
    assert_eq!(run.program, b"");
}

#[test]
fn empty_and_blank_lines_are_empty() {
    assert_eq!(parse(b""), CommandLine::Empty);
    assert_eq!(parse(b"   "), CommandLine::Empty);
    assert_eq!(parse(b"\t \n"), CommandLine::Empty);
}

/// The tokenizer's edges, exactly. Trailing whitespace must scan to `len` and stop (one byte
/// past is a fault) and must yield no token, empty or otherwise; a line with more tokens than
/// any buffer still yields every one of them.
#[test]
fn tokens_stop_at_trailing_whitespace_and_lose_none() {
    let tokens: std::vec::Vec<&[u8]> = Tokens::new(b"  a  bb  ").collect();
    assert_eq!(tokens, [&b"a"[..], &b"bb"[..]]);

    let line = b"1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18";
    assert_eq!(Tokens::new(line).count(), 18);
    assert_eq!(Tokens::new(line).last(), Some(&b"18"[..]));
    let mut done = Tokens::new(b"a");
    assert_eq!(done.next(), Some(&b"a"[..]));
    assert_eq!((done.next(), done.next()), (None, None));
}

/// A word iterator reads every token's quotes, says which word was quoted, and ends after the
/// first word it cannot read.
#[test]
fn words_take_the_quotes_off_and_end_at_the_first_misread() {
    let words: std::vec::Vec<(&[u8], bool)> = Words::new(b"cat 'a b' c")
        .map(|w| w.map(|w| (w.text(), w.is_quoted())))
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(words, [(&b"cat"[..], false), (b"a b", true), (b"c", false)]);

    let mut misread = Words::new(b"a 'b c");
    assert_eq!(
        misread.next().map(|w| w.map(|w| w.text())),
        Some(Ok(&b"a"[..]))
    );
    assert_eq!(
        misread.next(),
        Some(Err(Error::UnclosedQuote { offset: 2 }))
    );
    assert_eq!(misread.next(), None);
}

/// **Whitespace inside quotes is not a separator**, which is what makes a name
/// with a space in it a single token and therefore a single designation.
#[test]
fn a_quoted_span_is_one_token_however_many_spaces_are_in_it() {
    let tokens: std::vec::Vec<&[u8]> = Tokens::new(b"wc \"my notes.txt\"").collect();
    assert_eq!(tokens, [&b"wc"[..], &b"\"my notes.txt\""[..]]);
    // The quotes stay on here: what a token *means* is `Word::read`'s question, and keeping the
    // two apart is what lets one place refuse `a"b"` for every scanner.
    let tokens: std::vec::Vec<&[u8]> = Tokens::new(b"echo 'a  b' c").collect();
    assert_eq!(tokens, [&b"echo"[..], &b"'a  b'"[..], &b"c"[..]]);
}

/// The parser takes the quotes off, and what is left is the designation.
#[test]
fn a_quoted_operand_designates_the_bytes_between_the_quotes() {
    let r = parse_invocation(b"wc \"my notes.txt\"");
    assert_eq!(r.program, b"wc");
    assert_eq!(r.positionals(), [&b"my notes.txt"[..]]);
    assert!(r.is_quoted(0), "the flag is what stops it being expanded");
    assert_eq!(r.misquoted, None);
    // A bare operand is unchanged, so nothing about an ordinary line moved.
    assert!(!parse_invocation(b"wc notes.txt").is_quoted(0));
}

/// **A quoted token is never an option**, which is the sharpest edge quoting has here: `-r` is
/// what widens `rm`'s grant from one name to a subtree walk, and a quoted `-r` is a file name.
#[test]
fn quoting_keeps_a_dash_from_widening_a_grant() {
    let r = parse_invocation(b"rm \"-r\"");
    assert_eq!(r.short_options(), b"");
    assert_eq!(r.positionals(), [&b"-r"[..]]);
    // And unquoted it is still the option it always was.
    assert_eq!(parse_invocation(b"rm -r x").short_options(), b"r");
    // Same rule for `--mem`, which is an option that moves memory.
    let r = parse_invocation(b"deplete \"--mem\" 16");
    assert_eq!(r.memory_grant, None);
    assert_eq!(r.positionals(), [&b"--mem"[..], &b"16"[..]]);
    // ... while a quoted *value* is still the number it says.
    assert_eq!(
        parse_invocation(b"deplete --mem \"16\"").memory_grant,
        Some(16)
    );
}

/// A builtin's name is a word like any other, so quoting it still names it. Nothing about
/// authority turns on this; what turns on it is that a reader can quote anything without
/// wondering which words are exempt.
#[test]
fn a_quoted_builtin_name_still_names_the_builtin() {
    assert!(matches!(parse(b"\"help\""), CommandLine::Help));
    assert!(matches!(parse(b"'echo' hi"), CommandLine::Echo(b"hi")));
}

/// **A line whose quotes do not make sense is refused before a program is named**, because
/// otherwise "no such program" would be a true sentence about a word nobody typed.
#[test]
fn a_misquoted_line_is_refused_ahead_of_everything_else() {
    let r = parse_invocation(b"wc 'my notes.txt");
    assert_eq!(r.misquoted, Some(Error::UnclosedQuote { offset: 3 }));
    assert_eq!(
        plan(&r, WITH_DIRECTORY),
        Err(Error::UnclosedQuote { offset: 3 })
    );
    // Even when the program does not exist, so the ordering is real rather than incidental.
    let r = parse_invocation(b"nosuchprog 'x");
    assert_eq!(
        plan(&r, WITH_DIRECTORY),
        Err(Error::UnclosedQuote { offset: 11 })
    );
    // And the joining case.
    assert_eq!(
        parse_invocation(b"wc a\"b\"").misquoted,
        Some(Error::PartlyQuoted { offset: 4 })
    );
}

/// `--mem` at the very end of the line reads no value, and reads no memory past the token
/// array either; the missing value stays `None` for the plan to refuse.
#[test]
fn a_trailing_memory_flag_is_a_missing_value_not_a_read_past_the_line() {
    let r = parse_invocation(b"deplete --mem");
    assert_eq!(r.program, b"deplete");
    assert_eq!(r.memory_grant, None);
}

/// `--mem N` is exactly two tokens: the value is consumed with the flag and must not reappear
/// as an operand. The cursor step is the code under test, so the flag sits at index 1, where
/// stepping by the wrong arithmetic visibly lands somewhere else.
#[test]
fn a_memory_flag_consumes_its_value_and_nothing_after_it() {
    let r = parse_invocation(b"deplete --mem 4");
    assert_eq!(r.memory_grant, Some(4));
    assert!(r.positionals().is_empty(), "the value became an operand");
    assert_eq!(r.unexpected, None);
}

/// One past either ceiling lands in `unexpected`; the arrays are exactly their declared sizes,
/// so an off-by-one here is a write past the end, not a smaller refusal.
#[test]
fn the_flag_and_positional_ceilings_refuse_rather_than_overflow() {
    // Nine letters in one cluster, and MAXIMUM_SHORT_OPTIONS is eight.
    let r = parse_invocation(b"rm -abcdefghi x");
    assert_eq!(r.short_options(), b"");
    assert_eq!(r.unexpected, Some(&b"-abcdefghi"[..]));

    // Five operands, and MAXIMUM_POSITIONALS is four.
    let r = parse_invocation(b"prog a b c d e");
    assert_eq!(r.positionals().len(), MAXIMUM_POSITIONALS);
    assert_eq!(r.unexpected, Some(&b"e"[..]));
}

#[test]
fn help_is_a_builtin_and_everything_else_is_a_program() {
    // Three reserved words, and any other first token is a program name.
    assert_eq!(parse(b"help"), CommandLine::Help);
    assert_eq!(parse(b"  help  "), CommandLine::Help);
    let CommandLine::Run(r) = parse(b"frobnicate") else {
        panic!("a bare word must be a program invocation")
    };
    assert_eq!(r.program, b"frobnicate");

    // The navigation builtins parse to themselves. Builtins win over programs, so the program
    // namespace must never learn one of these names: it would be unreachable.
    assert_eq!(parse(b"pwd"), CommandLine::PrintWorkingDirectory);
    assert_eq!(parse(b"cd deeper"), CommandLine::ChangeDirectory(b"deeper"));
    assert_eq!(
        parse(b"cd"),
        CommandLine::ChangeDirectory(b""),
        "bare `cd` is your root"
    );
    assert_eq!(parse(b"ls"), CommandLine::List(b""));
    assert_eq!(parse(b"ls  sub "), CommandLine::List(b"sub"));
    assert_eq!(parse(b"mkdir logs"), CommandLine::MakeDirectory(b"logs"));
    assert_eq!(
        parse(b"touch logs"),
        CommandLine::Touch(TouchOperands {
            at: None,
            name: b"logs"
        })
    );
    assert_eq!(
        parse(b"touch"),
        CommandLine::Touch(TouchOperands {
            at: None,
            name: b""
        }),
        "bare `touch` needs a name"
    );
    // The arbitrary-instant form: two words after the flag, the RFC 3339 text
    // (kept exactly as typed, unparsed) and the name.
    assert_eq!(
        parse(b"touch -t 2030-01-01T00:00:00Z logs"),
        CommandLine::Touch(TouchOperands {
            at: Some(b"2030-01-01T00:00:00Z"),
            name: b"logs"
        })
    );
    // A name that merely starts with `-t` is not the flag: the guard requires whitespace or
    // end-of-input right after it.
    assert_eq!(
        parse(b"touch -template"),
        CommandLine::Touch(TouchOperands {
            at: None,
            name: b"-template"
        }),
        "-template must not be misread as -t plus a stray name"
    );
    // `bind`: one word for the target, everything after it (trimmed) for the name.
    assert_eq!(
        parse(b"bind logs/2026 recent"),
        CommandLine::Bind(b"logs/2026", b"recent"),
    );
    assert_eq!(
        parse(b"  bind   logs/2026   recent  "),
        CommandLine::Bind(b"logs/2026", b"recent"),
    );
    assert_eq!(
        parse(b"bind"),
        CommandLine::Bind(b"", b""),
        "bare `bind` needs both words"
    );
    assert_eq!(
        parse(b"bind logs/2026"),
        CommandLine::Bind(b"logs/2026", b""),
        "one word is a target with no name to file it under",
    );
    assert_eq!(
        parse(b"apropos capability"),
        CommandLine::Apropos(b"capability")
    );
    assert_eq!(
        parse(b"apropos  capability "),
        CommandLine::Apropos(b"capability")
    );
    // With no operand it is still the builtin, so the shell answers "that verb needs a word"
    // rather than looking for a program nobody has.
    assert_eq!(parse(b"apropos"), CommandLine::Apropos(b""));
}

/// **`vouch` takes one file and records it by its last component**. A bare
/// name is not a file by the prompt's rule, and a name the installed-programs table could not read back
/// as itself is refused before anything is sent.
/// **`user` takes a verb and one name**, and anything else is
/// [`UserVerb::Usage`], so a line the list could not hold never reaches it.
#[test]
fn user_takes_suspend_or_resume_and_one_name() {
    let CommandLine::User(tail) = parse(b"user  suspend  alice ") else {
        panic!("`user` is not its own command");
    };
    assert_eq!(user_verb(tail), UserVerb::Suspend(b"alice"));
    assert_eq!(user_verb(b"resume bob"), UserVerb::Resume(b"bob"));
    for bad in [
        &b""[..],
        b"suspend",
        b"suspend two names",
        b"delete alice",
        b"suspend #alice",
        b"resume seventeen-bytes!!",
    ] {
        assert_eq!(
            user_verb(bad),
            UserVerb::Usage,
            "{:?}",
            core::str::from_utf8(bad)
        );
    }
}

#[test]
fn vouch_takes_one_path_and_names_it_by_its_last_component() {
    let CommandLine::Vouch(tail) = parse(b"vouch  installed/unvouched ") else {
        panic!("`vouch` is not its own command");
    };
    assert_eq!(vouch_operand(tail), Some(&b"installed/unvouched"[..]));
    assert_eq!(
        vouched_name(b"installed/unvouched"),
        Some(&b"unvouched"[..])
    );
    assert_eq!(vouched_name(b"./a.out"), Some(&b"a.out"[..]));
    // A name travels on a page, so the last component may be as long as a file's name, and one
    // byte more is refused.
    let mut longest = b"./".to_vec();
    longest.extend([b'v'; crate::MAXIMUM_FILE_NAME_BYTES]);
    assert_eq!(
        vouched_name(&longest),
        Some(&longest[2..]),
        "a {}-byte name is recorded whole",
        crate::MAXIMUM_FILE_NAME_BYTES
    );
    assert_eq!(
        vouch_operand(b"./seventeen-bytes!!"),
        Some(&b"./seventeen-bytes!!"[..])
    );
    let mut over = longest.clone();
    over.push(b'v');
    for bad in [
        &b""[..],
        b"a.out",
        b"./a b",
        b"dir/",
        b"./..",
        b"./x#y",
        &over,
    ] {
        assert_eq!(vouch_operand(bad), None, "{:?}", core::str::from_utf8(bad));
    }
}

/// **A word that is not a builtin reaches the planner as a program name**, whatever the word:
/// `parse` keeps no catalog, so `jig`, `package` and `rm` are all program invocations, and which
/// of them names a program is the caller's catalog to answer.
#[test]
fn a_word_that_is_not_a_builtin_is_a_program_name() {
    for line in [
        &b"jig install greeting"[..],
        b"package install greeting",
        b"rm old.txt",
    ] {
        let CommandLine::Run(r) = parse(line) else {
            panic!(
                "{:?} must parse as a program invocation",
                core::str::from_utf8(line)
            );
        };
        assert_eq!(Some(r.program), line.split(|&b| b == b' ').next());
    }
}

/// **The verb is the second word, with the third beside it when both fit** ([`line_verb`]): `None`
/// for a bare program name, the second word alone when no third follows or the third would not
/// fit, both joined by one space when they fit, and `None` when the second word is longer than
/// [`MAXIMUM_VERB_BYTES`] or, quoted, holds a space itself.
#[test]
fn the_verb_is_the_second_word_and_the_third_when_both_fit() {
    let verb = |line: &[u8]| {
        let mut out = [0u8; MAXIMUM_VERB_BYTES];
        line_verb(line, &mut out).map(<[u8]>::to_vec)
    };
    assert_eq!(verb(b"jig"), None);
    assert_eq!(verb(b"jig list").as_deref(), Some(&b"list"[..]));
    assert_eq!(verb(b"jig list -u").as_deref(), Some(&b"list -u"[..]));
    assert_eq!(
        verb(b"jig 'install' greeting").as_deref(),
        Some(&b"install greeting"[..])
    );
    assert_eq!(verb(b"jig list -u extra").as_deref(), Some(&b"list -u"[..]));
    // A third word that does not fit beside the second leaves the second alone.
    assert_eq!(
        verb(b"jig list seventeen-bytes-x").as_deref(),
        Some(&b"list"[..])
    );
    // A second word one byte past the bound is no verb; one at the bound is.
    assert_eq!(verb(b"jig abcdefghijklmnopq"), None);
    assert_eq!(
        verb(b"jig abcdefghijklmnop").as_deref(),
        Some(&b"abcdefghijklmnop"[..])
    );
    assert_eq!(verb(b"jig 'list -u'"), None);
}

#[test]
fn echo_keeps_internal_spacing() {
    assert_eq!(
        parse(b"echo hello world"),
        CommandLine::Echo(b"hello world")
    );
    assert_eq!(
        parse(b"echo   two  spaces"),
        CommandLine::Echo(b"two  spaces")
    );
    assert_eq!(parse(b"echo"), CommandLine::Echo(b""));
}

#[test]
fn a_second_integer_is_unexpected_not_ignored() {
    let CommandLine::Run(r) = parse(b"count 3 5") else {
        panic!()
    };
    assert_eq!(r.positionals(), [&b"3"[..], &b"5"[..]]);
    assert_eq!(plan(&r, ShellHoldings::default()), Err(Error::Unexpected));
}

#[test]
fn memory_flag_must_have_a_numeric_value() {
    // `--mem twelve` is a missing grant, not a silent zero: parse_u64 rejects it, so deplete
    // sees "no --mem given" and refuses.
    let CommandLine::Run(r) = parse(b"deplete --mem twelve") else {
        panic!()
    };
    assert_eq!(r.memory_grant, None);
    assert_eq!(
        plan(&r, ShellHoldings::default()),
        Err(Error::MemoryGrantRequired)
    );
}

#[test]
fn capabilities_previews_the_command_you_would_have_typed() {
    // The tail is the line itself, so what you inspect and what you run cannot drift apart.
    assert_eq!(parse(b"caps"), CommandLine::Capabilities(b""));
    assert_eq!(
        parse(b"caps deplete --mem 16"),
        CommandLine::Capabilities(b"deplete --mem 16")
    );
    let CommandLine::Capabilities(tail) = parse(b"caps deplete --mem 16") else {
        panic!()
    };
    let (CommandLine::Run(previewed), CommandLine::Run(typed)) =
        (parse(tail), parse(b"deplete --mem 16"))
    else {
        panic!()
    };
    assert_eq!(
        plan(&previewed, ShellHoldings::default()),
        plan(&typed, ShellHoldings::default()),
        "the preview must plan the identical endowment to the command itself",
    );
}

/// **`time` runs the command you typed, so its tail has to parse back to that command**.
///
/// The same property `caps` has, and asserted the same way, because it is the same claim: the
/// tail is the line with the prefix word taken off, so what is timed and what would have run
/// plan the identical endowment. A prefix word that rewrote its tail (dropping an option,
/// re-tokenizing, inserting a grant) would make "what you time is what you run" a slogan.
#[test]
fn time_runs_the_command_you_would_have_typed() {
    assert_eq!(parse(b"time"), CommandLine::Time(b""));
    assert_eq!(
        parse(b"time deplete --mem 16"),
        CommandLine::Time(b"deplete --mem 16")
    );
    let CommandLine::Time(tail) = parse(b"time deplete --mem 16") else {
        panic!()
    };
    let (CommandLine::Run(timed), CommandLine::Run(typed)) =
        (parse(tail), parse(b"deplete --mem 16"))
    else {
        panic!()
    };
    assert_eq!(
        plan(&timed, ShellHoldings::default()),
        plan(&typed, ShellHoldings::default()),
        "timing a command must not change what it is granted",
    );

    // The operators survive the prefix: `time date | wc` times the pipeline, not `date` alone
    // (`caps` has the same test one layer up, in `swish::route`).
    assert_eq!(parse(b"time date | wc"), CommandLine::Time(b"date | wc"));
}

/// Assemble `line`'s argv and check it reads back as exactly `want`.
fn assert_words(line: &[u8], want: &[&[u8]]) {
    let mut page = [0u8; moho_abi::program_argument::PAGE_BYTES];
    assert_eq!(write_argument_page(line, &mut page), Ok(want.len() as u32));
    let got = moho_abi::program_argument::ArgumentPage::parse(&page)
        .expect("a page `write_argument_page` wrote reads back");
    assert_eq!(got.len(), want.len());
    assert!(got.iter().eq(want.iter().copied()));
}

fn refused(line: &[u8]) -> Error {
    write_argument_page(line, &mut [0u8; moho_abi::program_argument::PAGE_BYTES]).unwrap_err()
}

/// **Every word arrives as it was typed, and none is classified**. An option the shell
/// never heard of, a `--long=value`, an integer, and a quoted phrase with the quotes off; the
/// name first, as `argv[0]`. Past `parse_invocation`'s sixteen tokens too, because nothing is placed.
#[test]
fn argv_carries_every_word_as_typed() {
    assert_words(
        b"rg  -i --color=never 'two words' 8 \"a*b\"",
        &[b"rg", b"-i", b"--color=never", b"two words", b"8", b"a*b"],
    );
    let mut many = [b' '; 80];
    for i in 0..40 {
        many[2 * i] = b'w';
    }
    assert_words(&many, &[&b"w"[..]; 40]);
}

/// **An unquoted pattern is refused, not expanded and not passed through**: the words carry no
/// authority, so expanding one would hand over names and nothing they name. The same
/// bytes quoted are one word.
#[test]
fn argv_refuses_an_unquoted_pattern_and_passes_a_quoted_one() {
    assert_eq!(refused(b"rg foo *.rs"), Error::PatternInArguments);
    assert_words(b"rg foo '*.rs'", &[b"rg", b"foo", b"*.rs"]);
    assert_eq!(refused(b"rg 'foo"), Error::UnclosedQuote { offset: 3 });
}

/// **A line that does not fit is refused whole**, and the page it was being written onto is
/// left reading as no arguments rather than as the words that fitted.
#[test]
fn argv_refuses_a_line_past_one_page_and_leaves_no_argv() {
    let mut line = [b'x'; moho_abi::program_argument::MAXIMUM_RECORDS_BYTES + 3];
    line[..3].copy_from_slice(b"rg ");
    let mut page = [0u8; moho_abi::program_argument::PAGE_BYTES];
    assert_eq!(
        write_argument_page(&line, &mut page),
        Err(Error::ArgumentsTooLong)
    );
    // The builder writes no header for a line it refused, so the page reads as no page.
    assert!(moho_abi::program_argument::ArgumentPage::parse(&page).is_err());
}

// ---- survivor triage of the 2026-10-03 census ---------------------------------------------

#[test]
fn a_quoted_word_is_known_by_its_position_and_the_last_slot_is_readable() {
    let specification = parse_invocation(b"rm \"a\" b c d");
    assert!(specification.is_quoted(0));
    assert!(!specification.is_quoted(1));
    assert!(
        !specification.is_quoted(MAXIMUM_POSITIONALS),
        "past the end was not quoted"
    );
}

/// A line of words is taken while the page holds it. Each word costs its bytes and a four-byte
/// prefix, so the line that fills the page exactly is taken and one byte more is not.
#[test]
fn a_line_that_exactly_fills_the_argument_page_is_taken() {
    let capability = moho_abi::program_argument::MAXIMUM_RECORDS_BYTES;
    let word = |n: usize| {
        let mut line = [b'a'; 8192];
        line[..n].fill(b'a');
        line
    };
    let exact = word(capability - 4);
    assert_eq!(check_words(&exact[..capability - 4]), Ok(()));
    assert_eq!(
        check_words(&exact[..capability - 3]),
        Err(Error::ArgumentsTooLong)
    );
    // The cost is bytes plus four, not four times the bytes: two 1,100-byte words fit.
    let mut two = [b'a'; 2201];
    two[1100] = b' ';
    assert_eq!(check_words(&two), Ok(()));
}

/// A job number is read in base ten and bounded at two digits, so `%12` is job twelve and `%123`
/// names no job rather than wrapping or being truncated to one. Each case here is one an
/// off-by-one in the bound or the digit sum would get wrong.
#[test]
fn a_job_operand_is_two_decimal_digits_at_most() {
    assert_eq!(job_operand(b"%12"), Ok(Some(12)));
    assert_eq!(job_operand(b"99"), Ok(Some(99)));
    assert_eq!(job_operand(b"%123"), Err(NoJobNamed));
    assert_eq!(job_operand(b"%"), Err(NoJobNamed));
    assert_eq!(job_operand(b"%1a"), Err(NoJobNamed));
}

/// `-9` is the forcible tier only as a word of its own: `kill -9%1` names no job, rather than
/// being read as `kill -9 %1`.
#[test]
fn kill_reads_dash_nine_only_as_its_own_word() {
    assert_eq!(kill_operands(b"-9 %1"), Ok((true, 1)));
    assert_eq!(kill_operands(b"-9%1"), Err(NoJobNamed));
}

/// A line with more tokens than `parse_invocation` has room for is refused, not shortened. The seventeenth
/// token used to vanish without a trace, so `a b` after seven `--mem 1` pairs planned `a` and lost
/// `b`, which is a word the person typed and never had read.
#[test]
fn a_seventeenth_token_is_refused_and_never_dropped() {
    // Each `--mem 1` spends two tokens, so the program name and seven pairs are fifteen.
    let fifteen = b"p --mem 1 --mem 1 --mem 1 --mem 1 --mem 1 --mem 1 --mem 1";
    let line = |tail: &[u8]| {
        let mut v = fifteen.to_vec();
        v.extend_from_slice(tail);
        v
    };

    // Sixteen tokens fill the buffer and leave nothing over: nothing to refuse.
    let sixteen = line(b" a");
    let parsed = parse_invocation(&sixteen);
    assert_eq!(parsed.unexpected, None);
    assert_eq!(parsed.positionals(), [&b"a"[..]]);

    // One token past the sixteenth is named as the token nothing can place.
    let seventeen = line(b" a b");
    assert_eq!(parse_invocation(&seventeen).unexpected, Some(&b"b"[..]));

    // The first dropped token is the one named, however many follow it.
    let more = line(b" a b c");
    assert_eq!(parse_invocation(&more).unexpected, Some(&b"b"[..]));

    // Trailing whitespace after the sixteenth token is not a seventeenth token.
    let padded = line(b" a   ");
    assert_eq!(parse_invocation(&padded).unexpected, None);
}

/// An unplaceable token earlier on the line is the one named, not a later one that no room was
/// left for.
#[test]
fn the_earliest_token_nothing_can_place_is_named_when_the_line_is_also_too_long() {
    let parsed =
        parse_invocation(b"p -9 --mem 1 --mem 1 --mem 1 --mem 1 --mem 1 --mem 1 --mem 1 a b");
    assert_eq!(parsed.unexpected, Some(&b"-9"[..]));
}

/// The accessors answer what the line said: the `--mem` count, the token nothing can place, and
/// why the quotes do not make sense, each `None` on a line without one.
#[test]
fn the_invocation_accessors_answer_what_the_line_said() {
    let CommandLine::Run(r) = parse(b"deplete --mem 4") else {
        panic!("a program line")
    };
    assert_eq!(r.memory_grant(), Some(4));
    assert_eq!(r.unexpected(), None);
    assert_eq!(r.misquoted(), None);
    let CommandLine::Run(r) = parse(b"cat --bogus") else {
        panic!("a program line")
    };
    assert_eq!(r.memory_grant(), None);
    assert_eq!(r.unexpected(), Some(&b"--bogus"[..]));
    let CommandLine::Run(r) = parse(b"cat \"notes") else {
        panic!("a program line")
    };
    assert!(matches!(r.misquoted(), Some(Error::UnclosedQuote { .. })));
}
