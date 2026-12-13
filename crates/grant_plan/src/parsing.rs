//! **Reading a line**: `Tokens`, `Words`, `write_argument_page`, `parse`, the `user` and `vouch` verbs, `parse_invocation`,
//! and `ParsedInvocation`. `parse_invocation` is the only thing that builds a `ParsedInvocation`, so its fields stay private
//! here.
//!
//! The crate root re-exports every public item.
//!
//! Name: provisional (milestone 842 (the grant-plan crate root is split along its seams), 2026-10-11), as are its sibling modules' names.

use crate::{
    CommandLine, Error, MAXIMUM_SHORT_OPTIONS, MAXIMUM_VERB_BYTES, TouchOperands, parse_u64,
    split_first_word, verb_key, word,
};

/// **The tokens of a line, in order**: whitespace-separated, with the quotes left on. An
/// iterator, so it allocates nothing and stops only at the end of the line; no token is lost to a
/// full buffer. The name is provisional.
///
/// **Whitespace inside quotes is not a separator**. The quotes stay on the token, because this
/// iterator's job is where a token ends and [`word::Word::read`]'s is what it means; [`Words`]
/// asks both questions. That split is what lets [`parse_invocation`] refuse `a"b"` in one place
/// instead of every scanner having to.
///
/// ```
/// use grant_plan::Tokens;
///
/// let tokens: Vec<&[u8]> = Tokens::new(b"wc  \"my notes.txt\" -l ").collect();
/// assert_eq!(tokens, [&b"wc"[..], b"\"my notes.txt\"", b"-l"]);
/// ```
///
/// Name: provisional.
#[derive(Clone, Debug)]
#[must_use = "an iterator does nothing until it is read"]
pub struct Tokens<'a> {
    rest: &'a [u8],
}

impl<'a> Tokens<'a> {
    /// The tokens of `line`.
    ///
    /// Name: provisional.
    pub const fn new(line: &'a [u8]) -> Self {
        Tokens { rest: line }
    }
}

impl<'a> Iterator for Tokens<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        let mut one = [&b""[..]; 1];
        let (token, rest) = split_tokens(self.rest, &mut one);
        self.rest = rest;
        token.first().copied()
    }
}

impl core::iter::FusedIterator for Tokens<'_> {}

/// **The words of a line, in order**: each [`Tokens`] token read by [`word::Word::read`], with
/// its quotes taken off and whether they were there.
///
/// A token whose quotes do not make sense is an `Err` carrying its offset into the line, and the
/// iterator ends after it, because nothing after a misread word can be trusted to start where it
/// seems to. The name is provisional.
///
/// ```
/// use grant_plan::{Error, Words};
///
/// let mut words = Words::new(b"echo 'a  b' c");
/// assert_eq!(words.next().unwrap().unwrap().text(), b"echo");
/// let quoted = words.next().unwrap().unwrap();
/// assert_eq!((quoted.text(), quoted.is_quoted()), (&b"a  b"[..], true));
/// assert_eq!(words.next().unwrap().unwrap().text(), b"c");
/// assert!(words.next().is_none());
///
/// let mut misread = Words::new(b"echo x y\"z\"");
/// assert!(matches!(misread.nth(2), Some(Err(Error::PartlyQuoted { offset: 8, .. }))));
/// assert!(misread.next().is_none());
/// ```
///
/// Name: provisional.
#[derive(Clone, Debug)]
#[must_use = "an iterator does nothing until it is read"]
pub struct Words<'a> {
    line: &'a [u8],
    tokens: Tokens<'a>,
}

impl<'a> Words<'a> {
    /// The words of `line`.
    ///
    /// Name: provisional.
    pub const fn new(line: &'a [u8]) -> Self {
        Words {
            line,
            tokens: Tokens::new(line),
        }
    }
}

impl<'a> Iterator for Words<'a> {
    type Item = Result<word::Word<'a>, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        let token = self.tokens.next()?;
        let at = token.as_ptr() as usize - self.line.as_ptr() as usize;
        let read = word::Word::read(token).map_err(|r| r.shifted(at));
        if read.is_err() {
            self.tokens = Tokens::new(b"");
        }
        Some(read)
    }
}

impl core::iter::FusedIterator for Words<'_> {}

/// The words a program hears, as [`write_argument_page`] writes them: each [`Words`] word's text,
/// with an unquoted pattern refused, because the shell expands no pattern into a program's
/// words.
fn program_words(line: &[u8]) -> impl Iterator<Item = Result<&[u8], Error>> {
    Words::new(line).map(|w| {
        let w = w?;
        if !w.is_quoted() && byte_glob::has_magic(w.text()) {
            Err(Error::PatternInArguments)
        } else {
            Ok(w.text())
        }
    })
}

/// The tokenizer behind [`Tokens`]: the tokens of `line` that fit in `out`, and also the part of
/// `line` it did not reach because `out` was full: empty when
/// every token fit, and otherwise a slice that starts at or before the first token left over.
fn split_tokens<'a, 'b>(line: &'a [u8], out: &'b mut [&'a [u8]]) -> (&'b [&'a [u8]], &'a [u8]) {
    let mut n = 0;
    let mut i = 0;
    let mut c = word::Cursor::new();
    while i < line.len() && n < out.len() {
        // A whitespace byte can never open or close a quote, so the cursor's state cannot change
        // while it is being skipped and this loop does not have to step it.
        while i < line.len() && !c.is_open() && line[i].is_ascii_whitespace() {
            i += 1;
        }
        let start = i;
        while i < line.len() && !(!c.is_open() && line[i].is_ascii_whitespace()) {
            c.step(line[i]);
            i += 1;
        }
        if i > start {
            out[n] = &line[start..i];
            n += 1;
        }
    }
    (&out[..n], &line[i..])
}

/// **Assemble the argument vector of a program that hears words** (see
/// [`ProgramArgumentDeclaration::Words`](crate::ProgramArgumentDeclaration::Words)) onto `page`, and return how many
/// words it carries.
///
/// `line` is one command: the program's name and its words, no operator. Every word is read as
/// [`parse_invocation`] reads one, quotes off, and none is classified. The name is `argv[0]` as typed,
/// because `ripgrep` skips the first element and `clap` treats it as the binary's name. Refused,
/// with the page left not an argv, for [`check_words`]'s reasons, which the planner already asked
/// of the same line.
///
/// # Errors
///
/// [`Error::UnclosedQuote`] or [`Error::PartlyQuoted`] for a word whose quotes do not
/// make sense, [`Error::PatternInArguments`] for an unquoted pattern, and
/// [`Error::ArgumentsTooLong`] when the words do not fit on one page.
///
/// Name: ratified 2026-11-20 (UTC).
pub fn write_argument_page(
    line: &[u8],
    page: &mut [u8; moho_abi::program_argument::PAGE_BYTES],
) -> Result<u32, Error> {
    let mut b = moho_abi::program_argument::PageBuilder::new(page);
    for w in program_words(line) {
        b.push(w?).map_err(|_| Error::ArgumentsTooLong)?;
    }
    let count = b.finish().map_err(|_| Error::ArgumentsTooLong)?;
    // A page holds fewer records than it has bytes, so the count is far inside a `u32`.
    #[allow(clippy::cast_possible_truncation)]
    Ok(count as u32)
}

/// **Whether [`write_argument_page`] would take `line`**, without a page to write on. The planner asks it, so a
/// line is refused at the prompt, and in `caps`, before anything is spawned. Three reasons: quotes
/// that do not make sense ([`word::Word::read`]'s), an unquoted pattern
/// ([`Error::PatternInArguments`]), and more than one page ([`Error::ArgumentsTooLong`]). There
/// is no word-count ceiling beyond the page, unlike [`parse_invocation`]'s sixteen tokens, because nothing
/// here is placed into a slot.
///
/// # Errors
///
/// The refusals [`write_argument_page`] answers for the same line.
///
/// Name: provisional.
pub fn check_words(line: &[u8]) -> Result<(), Error> {
    let mut used = 0usize;
    for w in program_words(line) {
        used += moho_abi::program_argument::record_size_bytes(w?.len());
        if used > moho_abi::program_argument::MAXIMUM_RECORDS_BYTES {
            return Err(Error::ArgumentsTooLong);
        }
    }
    Ok(())
}

/// One table of the builtins: each word, and the [`CommandLine`] it answers given the rest of the
/// line. It writes both [`BUILTINS`] and the lookup [`parse`] makes, so a builtin cannot answer in
/// `parse` and be missing from the list, or the reverse.
macro_rules! builtin_table {
    ($($word:literal => |$rest:ident| $answer:expr,)*) => {
        /// **Every word [`parse`] answers as a builtin**, in byte order, for the shell's Tab
        /// completion. `parse` reads the same table, so a builtin is on this list exactly when a
        /// line starting with it is not a program invocation.
        ///
        /// Name: ratified 2026-11-20 (UTC).
        pub const BUILTINS: &[&[u8]] = &[$($word),*];

        /// The command a builtin's first word and the rest of its line make, or `None` when the
        /// word is not a builtin.
        fn builtin<'a>(first: &[u8], rest: &'a [u8]) -> Option<CommandLine<'a>> {
            match first {
                $($word => {
                    let $rest = rest;
                    Some($answer)
                })*
                _ => None,
            }
        }
    };
}

builtin_table! {
    b"apropos" => |rest| CommandLine::Apropos(rest.trim_ascii()),
    b"bg" => |rest| CommandLine::Background(rest.trim_ascii()),
    // One word for the target, and the trimmed rest for the name, untokenized.
    b"bind" => |rest| {
        let (target, name) = split_first_word(rest.trim_ascii());
        CommandLine::Bind(target, name.trim_ascii())
    },
    b"caps" => |rest| CommandLine::Capabilities(rest),
    // A path operand is one designation however many slashes it has, so `trim` is all the
    // classification it needs.
    b"cd" => |rest| CommandLine::ChangeDirectory(rest.trim_ascii()),
    b"echo" => |rest| CommandLine::Echo(rest),
    b"fg" => |rest| CommandLine::Foreground(rest.trim_ascii()),
    b"help" => |_rest| CommandLine::Help,
    b"jobs" => |_rest| CommandLine::Jobs,
    b"kill" => |rest| CommandLine::Kill(rest.trim_ascii()),
    b"ls" => |rest| CommandLine::List(rest.trim_ascii()),
    b"mkdir" => |rest| CommandLine::MakeDirectory(rest.trim_ascii()),
    b"pwd" => |_rest| CommandLine::PrintWorkingDirectory,
    b"scope" => |rest| CommandLine::Scope(rest),
    b"time" => |rest| CommandLine::Time(rest),
    // One path, or with `-t` two words: the instant's text, unparsed, and then the name.
    b"touch" => |rest| touch_operands(rest.trim_ascii()),
    b"user" => |rest| CommandLine::User(rest.trim_ascii()),
    b"vouch" => |rest| CommandLine::Vouch(rest.trim_ascii()),
    b"wait" => |rest| CommandLine::Wait(rest.trim_ascii()),
    b"xargs" => |rest| CommandLine::Xargs(rest),
}

/// `touch`'s operands: one path, or after `-t` the instant's text and then the name.
fn touch_operands(rest: &[u8]) -> CommandLine<'_> {
    match rest.strip_prefix(b"-t") {
        Some(after_flag) if after_flag.is_empty() || after_flag[0].is_ascii_whitespace() => {
            let (at, name) = split_first_word(after_flag.trim_ascii());
            CommandLine::Touch(TouchOperands {
                at: Some(at),
                name: name.trim_ascii(),
            })
        }
        _ => CommandLine::Touch(TouchOperands {
            at: None,
            name: rest,
        }),
    }
}

/// `trimmed`, a slice of `line`, read as a program's invocation, with a quoting refusal's offset
/// moved from `trimmed` to `line`.
fn run<'a>(line: &'a [u8], trimmed: &'a [u8]) -> CommandLine<'a> {
    let mut invocation = parse_invocation(trimmed);
    let at = trimmed.as_ptr() as usize - line.as_ptr() as usize;
    invocation.misquoted = invocation.misquoted.map(|r| r.shifted(at));
    CommandLine::Run(invocation)
}

/// Parse a whole command line into a [`CommandLine`]. Pure and allocation-free.
///
/// The first token selects the command, and one that is not a builtin is a **program name**.
/// `echo` keeps the rest of the line verbatim; the prefix words (`caps`, `time`, `xargs`) keep it
/// unsplit, since their operand is a command line; everything else works on tokens. Builtins win
/// over programs, so the shell's program table must never learn a name
/// that is also a builtin.
///
/// A line that starts with `--mem`, such as `--mem 4`, answers [`CommandLine::Run`] with an empty
/// program name, since the line names no program. The caller resolves a program's name to its
/// manifest, and the empty name is one no program has.
///
/// Name: provisional.
pub fn parse(line: &[u8]) -> CommandLine<'_> {
    let trimmed = line.trim_ascii();
    if trimmed.is_empty() {
        return CommandLine::Empty;
    }
    let (first, rest) = split_first_word(trimmed);
    // A quoted builtin name still names the builtin. A first word whose quotes do not make sense
    // falls through to `parse_invocation`, the one place a quoting refusal is raised.
    let Ok(first) = word::Word::read(first) else {
        return run(line, trimmed);
    };
    // `rm` is deliberately not a builtin: a builtin runs with the shell's whole endowment, and a
    // destructive loop takes an attenuated grant instead. Whether a program exists is the
    // planner's question, not the parser's.
    builtin(first.text, rest).unwrap_or_else(|| run(line, trimmed))
}

/// **The tail of an `swish` line, or `None` when the line starts with another word** (milestone
/// 52, DECISIONS §160 (what a subshell copies)). The shell asks this before it splits the line,
/// because the tail is one command line meant for the child: `swish -c 'a | b'` must keep its pipe.
///
/// The first word is read the way [`parse`] reads it, quotes included, so `'swish' -c date` names
/// the same form. Everything after it comes back as typed, from its first byte, for
/// [`isolate_operand`].
///
/// Name: provisional.
#[must_use]
pub fn isolate_tail(line: &[u8]) -> Option<&[u8]> {
    let trimmed = line.trim_ascii_start();
    let (first, rest) = split_first_word(trimmed);
    let word = word::Word::read(first).ok()?;
    (word.text() == b"swish").then_some(rest)
}

/// **`swish`'s operand: what the child is passed and the one command line after `-c`** (milestone
/// 52 (subshells without `fork`), DECISIONS §160 (what a subshell copies); the pass list ruled
/// 2026-12-12 (UTC), nifeos/nife#4771). The form is `-c [--pass <names>] <line>`. The child runs
/// exactly what was quoted, so the parent reads the line as one word and never splits it: a
/// pipeline, a quote or a pattern inside it reaches the child as the bytes typed.
///
/// The answer is `(names, line)`. `names` is the list after `--pass` exactly as typed (one unquoted
/// word, comma-separated), or empty without `--pass`; this crate does not know the names, it only
/// splits the form. `line` has its quotes off, once, because the child's own parser must see the
/// line rather than the shell's spelling of it. Nothing else is read: an option that is not `-c`,
/// `--pass` without a list or before `-c`, no line, or a second word is a refusal, and each says the
/// form.
///
/// # Errors
///
/// [`Error::IsolateMalformed`] when the tail is not `-c`, an optional `--pass` and its list, and one
/// word, [`Error::IsolateNotOneWord`] when more follows the word, and [`Error::UnclosedQuote`] or
/// [`Error::PartlyQuoted`] for a word whose quotes do not make sense, as [`parse_invocation`]
/// answers for any other word.
///
/// # Examples
///
/// ```
/// use grant_plan::{Error, isolate_operand};
///
/// assert_eq!(isolate_operand(b" -c 'echo hi | wc'"), Ok((&b""[..], &b"echo hi | wc"[..])));
/// assert_eq!(isolate_operand(b" -c date"), Ok((&b""[..], &b"date"[..])));
/// assert_eq!(isolate_operand(b""), Err(Error::IsolateMalformed));
/// assert_eq!(isolate_operand(b" -x date"), Err(Error::IsolateMalformed));
/// assert_eq!(isolate_operand(b" -c 'date' wc"), Err(Error::IsolateNotOneWord));
/// assert_eq!(
///     isolate_operand(b" -c --pass clock,network 'date'"),
///     Ok((&b"clock,network"[..], &b"date"[..]))
/// );
/// assert_eq!(isolate_operand(b" -c --pass"), Err(Error::IsolateMalformed));
/// assert_eq!(isolate_operand(b" -c --pass clock"), Err(Error::IsolateMalformed));
/// assert_eq!(isolate_operand(b" --pass clock -c date"), Err(Error::IsolateMalformed));
/// ```
///
/// Name: provisional.
pub fn isolate_operand(tail: &[u8]) -> Result<(&[u8], &[u8]), Error> {
    let rest = tail.trim_ascii_start();
    let (flag, mut after) = split_first_word(rest);
    if flag != b"-c" {
        return Err(Error::IsolateMalformed);
    }
    let mut names: &[u8] = b"";
    let (mut token, mut leftover) = split_first_word(after);
    if token == b"--pass" {
        // The word after `--pass` is the list; the one word follows it.
        (names, after) = split_first_word(leftover);
        if names.is_empty() {
            return Err(Error::IsolateMalformed);
        }
        (token, leftover) = split_first_word(after);
    }
    if token.is_empty() {
        return Err(Error::IsolateMalformed);
    }
    if !leftover.trim_ascii().is_empty() {
        return Err(Error::IsolateNotOneWord);
    }
    // The whitespace is part of `after`'s offset: a quote refusal is reported against the line.
    let word = word::Word::read(token).map_err(|r| r.shifted(tail.len() - after.len()))?;
    // `swish -c ''` names no line to run, which is the malformed form rather than an empty child.
    if word.text().is_empty() {
        return Err(Error::IsolateMalformed);
    }
    Ok((names, word.text()))
}

/// **An operand that names no job**: what [`job_operand`] and [`kill_operands`] answer for a tail
/// that is not `%N` or `N` counted from one, or, for `kill`, that names no job at all. It carries no
/// detail, as each builtin says in its own words which form it takes.
///
/// Name: provisional.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NoJobNamed;

impl core::fmt::Display for NoJobNamed {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("that names no job: write %N or N, counted from one")
    }
}

impl core::error::Error for NoJobNamed {}

/// **Which job an operand names**: `%N` or a bare `N`, counted from one. `Ok(None)`
/// is an empty operand (every job to `wait`, the newest to `fg`); [`NoJobNamed`] is any other
/// operand.
///
/// ```
/// use grant_plan::{NoJobNamed, job_operand};
/// assert_eq!(job_operand(b"%2"), Ok(Some(2)));
/// assert_eq!(job_operand(b"2"), Ok(Some(2)));
/// assert_eq!(job_operand(b""), Ok(None));
/// assert_eq!(job_operand(b"%0"), Err(NoJobNamed));
/// assert_eq!(job_operand(b"%1 %2"), Err(NoJobNamed));
/// ```
///
/// # Errors
///
/// [`NoJobNamed`] for an operand that is not `%N` or `N` with `N` from 1 to 99.
///
/// Name: ratified 2026-11-20 (UTC).
pub fn job_operand(tail: &[u8]) -> Result<Option<usize>, NoJobNamed> {
    let t = tail.trim_ascii();
    if t.is_empty() {
        return Ok(None);
    }
    let digits = t.strip_prefix(b"%").unwrap_or(t);
    // Two digits is the whole range a job number can have; anything longer names no job, and
    // refusing it here keeps the sum below from overflowing.
    if digits.is_empty() || digits.len() > 2 || !digits.iter().all(u8::is_ascii_digit) {
        return Err(NoJobNamed);
    }
    let n = digits
        .iter()
        .fold(0usize, |n, d| n * 10 + usize::from(d - b'0'));
    if n == 0 { Err(NoJobNamed) } else { Ok(Some(n)) }
}

/// **`kill`'s operands**: whether `-9` asked for the forcible tier, and
/// the job, which is required rather than guessed.
///
/// ```
/// use grant_plan::{NoJobNamed, kill_operands};
/// assert_eq!(kill_operands(b"%1"), Ok((false, 1)));
/// assert_eq!(kill_operands(b"-9 %3"), Ok((true, 3)));
/// assert_eq!(kill_operands(b""), Err(NoJobNamed));
/// assert_eq!(kill_operands(b"-15 %1"), Err(NoJobNamed));
/// ```
///
/// # Errors
///
/// [`NoJobNamed`] when no job follows the optional `-9`, or the operand names none.
///
/// Name: ratified 2026-11-20 (UTC).
pub fn kill_operands(tail: &[u8]) -> Result<(bool, usize), NoJobNamed> {
    let t = tail.trim_ascii();
    let (force, job) = match t.strip_prefix(b"-9") {
        Some(rest) if rest.first().is_some_and(u8::is_ascii_whitespace) => (true, rest),
        _ => (false, t),
    };
    match job_operand(job) {
        Ok(Some(n)) => Ok((force, n)),
        _ => Err(NoJobNamed),
    }
}

/// **What `user` was asked to do.**
///
/// Name: provisional.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
#[non_exhaustive]
pub enum UserVerb<'a> {
    /// `user suspend <name>`: list the identity as suspended.
    Suspend(&'a [u8]),
    /// `user resume <name>`: take the identity off the list.
    Resume(&'a [u8]),
    /// Anything else. The shell answers with the two forms and changes nothing.
    Usage,
}

/// Classify [`CommandLine::User`]'s tail: a verb and one name of at most [`crate::MAXIMUM_WORDS_NAME_BYTES`] bytes, the
/// most an identity can be and still have a subtree.
///
/// Name: provisional.
pub fn user_verb(tail: &[u8]) -> UserVerb<'_> {
    let (verb, rest) = split_first_word(tail.trim_ascii());
    let name = rest.trim_ascii();
    let one_name = !name.is_empty()
        && name.len() <= crate::MAXIMUM_WORDS_NAME_BYTES
        && !name.starts_with(b"#")
        && !name.iter().any(u8::is_ascii_whitespace);
    match verb {
        b"suspend" if one_name => UserVerb::Suspend(name),
        b"resume" if one_name => UserVerb::Resume(name),
        _ => UserVerb::Usage,
    }
}

/// Classify [`CommandLine::Vouch`]'s tail: one operand, a path (it has a `/`), whose last component
/// ([`vouched_name`]) the installed-programs table can record. `None` for anything else, which the shell
/// answers with what it takes.
///
/// Name: ratified 2026-11-20 (UTC).
pub fn vouch_operand(tail: &[u8]) -> Option<&[u8]> {
    let path = tail.trim_ascii();
    let one_word = !path.is_empty() && !path.iter().any(u8::is_ascii_whitespace);
    match vouched_name(path) {
        Some(_) if one_word && path.contains(&b'/') => Some(path),
        _ => None,
    }
}

/// **The name a vouched file is recorded under**: its path's last component, which is what a
/// person sees in `caps`. `None` when it is empty, longer than the [`crate::MAXIMUM_FILE_NAME_BYTES`] bytes
/// a name's page carries, `.` or `..`, or holds a `#`, which the installed-programs table's lines
/// cannot carry.
///
/// Name: provisional.
pub fn vouched_name(path: &[u8]) -> Option<&[u8]> {
    let name = path.rsplit(|&b| b == b'/').next().unwrap_or(path);
    let recordable = !name.is_empty()
        && name.len() <= crate::MAXIMUM_FILE_NAME_BYTES
        && name != b"."
        && name != b".."
        && !name.contains(&b'#');
    recordable.then_some(name)
}

/// Parse a whole program invocation (the line, starting at the program name) into a [`ParsedInvocation`].
///
/// It recognizes `--mem N` in any position and takes the first other token as the program name;
/// every token after that is kept **in order and unclassified**, because deciding which one is the
/// argument and which is the file needs the manifest (see [`plan_against`](crate::plan_against)). The one thing it does
/// classify is a flag: a token starting with `-` that is not `--mem` is refused rather than allowed
/// to fall into the file position, which is the single way a typo could otherwise become a
/// capability transfer.
///
/// Name: ratified 2026-11-20 (UTC).
pub fn parse_invocation(line: &[u8]) -> ParsedInvocation<'_> {
    let mut toks: [&[u8]; 16] = [b""; 16];
    let (toks, left_over) = split_tokens(line, &mut toks);

    let mut memory_grant = None;
    let mut program: &[u8] = b"";
    let mut positional_tokens = [&b""[..]; MAXIMUM_POSITIONALS];
    let mut quoted_positionals = [false; MAXIMUM_POSITIONALS];
    let mut positional_count = 0;
    let mut short_options = [0u8; MAXIMUM_SHORT_OPTIONS];
    let mut short_option_count = 0;
    let mut unexpected = None;
    let mut misquoted = None;
    let mut have_program = false;

    let mut i = 0;
    while i < toks.len() {
        // The quotes come off before anything is classified: `"--mem"` is a name and `--mem` an
        // option, and checking for flags first would make a quoted name into a flag.
        let (t, quoted) = match word::Word::read(toks[i]) {
            Ok(w) => (w.text, w.quoted),
            Err(r) => {
                if misquoted.is_none() {
                    let at = toks[i].as_ptr() as usize - line.as_ptr() as usize;
                    misquoted = Some(r.shifted(at));
                }
                i += 1;
                continue;
            }
        };
        if !quoted && t == b"--mem" {
            // The next token is the page count. A missing or non-numeric value leaves memory_grant None,
            // which the plan turns into MemoryGrantRequired for a program that needs it.
            if i + 1 < toks.len() {
                // Unquoted first, so `--mem "16"` is the same grant as `--mem 16`. Quoting decides
                // what a word is and this one has to be a number either way.
                memory_grant = word::Word::read(toks[i + 1])
                    .ok()
                    .and_then(|w| parse_u64(w.text));
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        // A quoted token is never an option: `rm "-r"` names a file called `-r`, not the flag that
        // widens a directory grant.
        if !quoted && t.first() == Some(&b'-') {
            // A cluster of short options (`-r`, `-rf`), kept for the manifest to check. Anything
            // else shaped like a flag is refused, so an unknown flag never designates a file.
            let letters = &t[1..];
            let short = !letters.is_empty() && letters.iter().all(u8::is_ascii_alphabetic);
            if short && short_option_count + letters.len() <= MAXIMUM_SHORT_OPTIONS {
                for &c in letters {
                    short_options[short_option_count] = c;
                    short_option_count += 1;
                }
            } else if unexpected.is_none() {
                unexpected = Some(t);
            }
        } else if !have_program {
            program = t;
            have_program = true;
        } else if positional_count < MAXIMUM_POSITIONALS {
            positional_tokens[positional_count] = t;
            quoted_positionals[positional_count] = quoted;
            positional_count += 1;
        } else if unexpected.is_none() {
            unexpected = Some(t);
        }
        i += 1;
    }

    // A token the buffer had no room for is one nothing can place, the same as one past
    // `MAXIMUM_POSITIONALS`: dropping it would lose authority the person typed. The first
    // unplaceable token in line order is the one named, so a flag earlier on the line wins.
    if unexpected.is_none() {
        unexpected = Tokens::new(left_over).next();
    }

    ParsedInvocation {
        program,
        line,
        memory_grant,
        positional_tokens,
        quoted_positionals,
        positional_count,
        short_options,
        short_option_count,
        unexpected,
        misquoted,
    }
}

/// The most positional tokens a [`ParsedInvocation`] keeps. Two would cover every manifest shape today (an
/// argument and a file); the headroom exists so a third token is *refused* rather than dropped
/// before anything looks at it.
///
/// Name: ratified 2026-10-27 (#2797).
pub const MAXIMUM_POSITIONALS: usize = 4;

/// The parsed form of a program invocation, before the manifest check. [`plan_against`](crate::plan_against) turns it into an
/// [`Endowment`](crate::Endowment) or a [`Error`].
///
/// **The positional tokens are deliberately unclassified here.** The parser knows the shape of a
/// token, not what it means: which one is the integer argument and which is the file is a question
/// only the program's [`Manifest`](crate::Manifest) can answer, and a line needs no `file:` prefix
/// because the manifest already answers it. Keeping them in order and letting [`plan_against`](crate::plan_against)
/// place them is what makes that true in the code rather than only in the prose.
///
/// Name: ratified 2026-10-18 (calef: "Approve the family").
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct ParsedInvocation<'a> {
    /// The program name as typed (may not resolve).
    pub(crate) program: &'a [u8],
    /// **The whole invocation as it was typed**, which is what a program that hears words is given
    /// ([`ProgramArgumentDeclaration::Words`]). Everything else here is a classification of it, and a
    /// classification is exactly what such a program must not get.
    line: &'a [u8],
    /// `--mem N`, if given. Recognized before or after the program name, so `fill --mem 16` and
    /// `--mem 16 fill` grant the same.
    pub(crate) memory_grant: Option<u64>,
    /// The positional tokens after the program name, in order, filled prefix in `positional_tokens[..positional_count]`.
    positional_tokens: [&'a [u8]; MAXIMUM_POSITIONALS],
    positional_count: usize,
    /// The short-option letters typed, in order, filled prefix in `short_options[..short_option_count]`. Collected without
    /// knowing the program, because **an option letter is not authority**: what it may do is widen a
    /// grant, and that is decided in [`plan_against`] against the manifest, at the prompt, before
    /// anything is spawned. A letter no manifest declares is [`Error::NoSuchOption`] there.
    short_options: [u8; MAXIMUM_SHORT_OPTIONS],
    short_option_count: usize,
    /// Which of [`positionals`](ParsedInvocation::positionals) were quoted, in the same order. A quoted word
    /// is **never a pattern**, whatever bytes are in it, which is the one authority-visible thing
    /// quoting does: `rm "*.txt"` designates one name and `rm *.txt` designates a set.
    quoted_positionals: [bool; MAXIMUM_POSITIONALS],
    /// A token nothing can place: a flag-shaped token that is not `--mem`, or one past
    /// [`MAXIMUM_POSITIONALS`]. Kept so the shell refuses it rather than silently ignoring
    /// authority the user thought they were granting. A **flag** that fell through to the file
    /// position would be the one way a typo could turn into a capability transfer, so it never
    /// reaches that position.
    pub(crate) unexpected: Option<&'a [u8]>,
    /// **The line's quotes do not make sense** ([`Error::UnclosedQuote`] or
    /// [`Error::PartlyQuoted`]), carried rather than returned because [`parse_invocation`] has no error
    /// channel and because this is a fact about the *line*, not about any program.
    ///
    /// [`plan_against_with_streams`](crate::plan_against_with_streams) answers it **before** it resolves the program, which is the one place
    /// the ordering matters: a line whose words cannot be read has no reliable first word either, so
    /// "no such program" would be a true sentence about a name nobody typed.
    pub(crate) misquoted: Option<Error>,
}

impl<'a> ParsedInvocation<'a> {
    /// The program name as typed, which may not resolve.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn program(&self) -> &'a [u8] {
        self.program
    }

    /// **The same invocation, naming `program` instead**: what a shell runs once a bare word has
    /// resolved to an installed path, with every other part of the line kept as parsed.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn with_program(mut self, program: &'a [u8]) -> Self {
        self.program = program;
        self
    }

    /// `--mem N`, if the line gave it.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn memory_grant(&self) -> Option<u64> {
        self.memory_grant
    }

    /// A token nothing can place, which the planner refuses: a flag-shaped token that is not
    /// `--mem`, or one past [`MAXIMUM_POSITIONALS`].
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn unexpected(&self) -> Option<&'a [u8]> {
        self.unexpected
    }

    /// Why the line's quotes do not make sense, if they do not: [`Error::UnclosedQuote`] or
    /// [`Error::PartlyQuoted`], which the planner answers before it resolves the program.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn misquoted(&self) -> Option<Error> {
        self.misquoted
    }

    /// The positional tokens, in the order typed. [`plan_against`](crate::plan_against) places them into the slots the
    /// manifest declares; nothing else should interpret them.
    ///
    /// Name: provisional.
    pub fn positionals(&self) -> &[&'a [u8]] {
        &self.positional_tokens[..self.positional_count]
    }

    /// The whole invocation as typed, for [`write_argument_page`]. See the field.
    ///
    /// Name: provisional.
    pub fn line(&self) -> &'a [u8] {
        self.line
    }

    /// The short-option letters typed, in order. Meaningless until a manifest says which exist.
    ///
    /// Name: ratified 2026-11-20 (UTC).
    pub fn short_options(&self) -> &[u8] {
        &self.short_options[..self.short_option_count]
    }

    /// **Whether positional `i` was quoted**, which is the whole of what quoting decides about
    /// authority: a quoted word designates itself and is never expanded, so `rm "*.txt"` hands over
    /// one name where `rm *.txt` hands over a set.
    ///
    /// `false` for an index past the end, because a word that is not there was not quoted.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn is_quoted(&self, i: usize) -> bool {
        i < self.positional_count && self.quoted_positionals[i]
    }
}

#[cfg(kani)]
mod verification;

#[cfg(test)]
mod tests;

/// **The line's verb**: its second word, quotes off, as the program will hear it as `argv[1]`
/// (the reading [`write_argument_page`] assembles the page from), followed by a
/// space and the third word when both fit in [`MAXIMUM_VERB_BYTES`] bytes, which is the key a verb with
/// an option has (`list -u`). `None` when there is no second word, when it is longer than
/// [`MAXIMUM_VERB_BYTES`], or when it holds a space itself, so a quoted `'list -u'` is no verb. Copied
/// into `out`, because a quoted word's text is a temporary.
///
/// Name: ratified 2026-11-20 (UTC).
pub fn line_verb<'o>(line: &[u8], out: &'o mut [u8; MAXIMUM_VERB_BYTES]) -> Option<&'o [u8]> {
    let mut seen = 0usize;
    let mut held = [[0u8; MAXIMUM_VERB_BYTES]; 2];
    let mut lens = [None; 2];
    for w in program_words(line).map_while(Result::ok).take(3) {
        seen += 1;
        if seen >= 2 && w.len() <= MAXIMUM_VERB_BYTES {
            held[seen - 2][..w.len()].copy_from_slice(w);
            lens[seen - 2] = Some(w.len());
        }
    }
    let verb = &held[0][..lens[0]?];
    let option = lens[1].map(|n| &held[1][..n]);
    verb_key(verb, option, out)
}
