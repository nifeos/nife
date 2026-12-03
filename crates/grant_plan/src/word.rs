//! **Quoting: what a word is, and therefore what a command designates**.
//!
//! Quoting delimits a word and never rewrites one, so every token stays a slice of the line and
//! what is between the quotes is exactly what is designated. `'...'` and `"..."` wrap a whole word,
//! there is no backslash escape, and two quoted pieces are not joined ([`Error::PartlyQuoted`]).
//! Quoting suppresses pattern expansion and changes nothing else about authority; `'` and `"` are
//! both literal while the shell has no variables.
//!
//! Name: provisional.

//! # BUGS
//!
//! - **No backslash escape while tokens are slices.** `my\ notes.txt` names a file whose name
//!   contains a backslash, and `navigation::is_valid_component` refuses that byte, so the line is refused.
//! - **Adjacent pieces are not joined.** `a"b"` and `'it''s'` are refused where a POSIX (Portable Operating System Interface) shell joins them.
//! - **`"$?"` prints `$?`**, because both forms are literal; variables will have to split them.

use crate::Error;

/// The two quote characters. Named because three files scan for them and a bare `b'\''` in a match
/// arm is the sort of thing that gets typed as `b'"'` once.
///
/// Name: provisional.
pub const SINGLE: u8 = b'\'';
/// See [`SINGLE`].
///
/// Name: provisional.
pub const DOUBLE: u8 = b'"';

/// Which quote a [`Cursor`] is inside.
///
/// Name: provisional.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum Quote {
    /// Not inside a quoted span. An operator here is an operator.
    #[default]
    Bare,
    /// Inside `'...'`.
    Single,
    /// Inside `"..."`.
    Double,
}

/// **A cursor that says, byte by byte, whether what it is looking at is an operator or a letter.**
///
/// Shared by three scanners that cannot share a tokenizer: [`crate::Tokens`] on whitespace,
/// [`crate::line::split`] on `>`, `<` and `|`, and the shell's sequence splitter on `;`, `&&` and
/// `||`. What they share is "is this byte quoted", a two-bit state machine.
///
/// ```
/// use grant_plan::word::Cursor;
///
/// // `echo "a > b"` has no redirection in it: the `>` arrives while the cursor is open.
/// let line = b"echo \"a > b\"";
/// let mut c = Cursor::new();
/// let mut redirects = false;
/// for &b in line {
///     if c.step(b) && b == b'>' {
///         redirects = true;
///     }
/// }
/// assert!(!redirects);
/// assert!(!c.is_open(), "the quote was closed");
/// ```
///
/// Name: provisional.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Cursor {
    quote: Quote,
}

impl Cursor {
    /// A cursor at the start of a line, outside any quote.
    ///
    /// Name: provisional.
    pub fn new() -> Self {
        Self::default()
    }

    /// **Feed the byte at the cursor and say whether it is bare.**
    ///
    /// `true` means the byte is outside every quote and is not itself a quote character, so a
    /// caller scanning for operators may act on it. `false` means it is quoted text or the quote
    /// itself, and the caller must treat it as an ordinary byte of the word.
    ///
    /// Name: provisional.
    pub fn step(&mut self, b: u8) -> bool {
        match (self.quote, b) {
            (Quote::Bare, SINGLE) => {
                self.quote = Quote::Single;
                false
            }
            (Quote::Bare, DOUBLE) => {
                self.quote = Quote::Double;
                false
            }
            (Quote::Single, SINGLE) | (Quote::Double, DOUBLE) => {
                self.quote = Quote::Bare;
                false
            }
            (Quote::Bare, _) => true,
            _ => false,
        }
    }

    /// Whether the cursor is inside a quoted span right now.
    ///
    /// A whitespace byte never changes this state, so a scanner skipping whitespace can consult
    /// this instead of stepping, which is what [`crate::Tokens`] does.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.quote != Quote::Bare
    }
}

/// **A token with its quotes taken off, and whether they were there.**
///
/// The flag is not decoration. It is what stops `rm "*.txt"` from being expanded, and it is
/// therefore part of what the line designates rather than part of how it was spelled.
///
/// Name: provisional.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct Word<'a> {
    /// The bytes the token designates: the span between the quotes, or the whole token when it had
    /// none. Always a slice of the line.
    pub(crate) text: &'a [u8],
    /// Whether quotes were what made this word a word. A quoted word is never a pattern, whatever
    /// bytes are in it.
    pub(crate) quoted: bool,
}

impl<'a> Word<'a> {
    /// **Take the quotes off one whole token.**
    ///
    /// The token is what a quote-aware tokenizer produced, so any quotes are on the ends. A token with
    /// no quote byte is the word; a matching pair on the ends with no copy of itself inside wraps the
    /// word; anything else is refused, because the line means exactly what it says or it does not run.
    ///
    /// # Errors
    ///
    /// [`Error::UnclosedQuote`] for an opening quote with no partner, and
    /// [`Error::PartlyQuoted`] for quotes that wrap only part of the token. The offset is into
    /// `token`: the opening quote for the first, and the first quote that does not wrap the token for
    /// the second.
    ///
    /// # Examples
    ///
    /// ```
    /// use grant_plan::word::Word;
    ///
    /// // The gap this closes: a name with a space in it.
    /// assert_eq!(Word::read(b"\"my notes.txt\"").unwrap().text(), b"my notes.txt");
    /// // Quoted, so nothing will expand it.
    /// assert!(Word::read(b"'*.txt'").unwrap().is_quoted());
    /// // Bare, so it is a pattern and designates a set.
    /// assert!(!Word::read(b"*.txt").unwrap().is_quoted());
    /// // The other quote is an ordinary byte inside a quoted word.
    /// assert_eq!(Word::read(b"\"it's\"").unwrap().text(), b"it's");
    /// ```
    ///
    /// Name: provisional.
    pub fn read(token: &'a [u8]) -> Result<Self, Error> {
        let Some(&first) = token.first() else {
            return Ok(Word::bare(token));
        };
        if first != SINGLE && first != DOUBLE {
            // One pass for both quotes: `contains` searches with memchr, too costly for the proofs.
            return match token.iter().position(|&b| b == SINGLE || b == DOUBLE) {
                Some(offset) => Err(Error::PartlyQuoted { offset }),
                None => Ok(Word::bare(token)),
            };
        }
        let inner = &token[1..];
        match inner.iter().position(|&b| b == first) {
            // The closing quote is the last byte, so the pair wraps the whole token.
            Some(at) if at + 2 == token.len() => Ok(Word {
                text: &token[1..token.len() - 1],
                quoted: true,
            }),
            // It closes early, so something outside the quotes would have to be joined on.
            Some(at) => Err(Error::PartlyQuoted { offset: at + 1 }),
            None => Err(Error::UnclosedQuote { offset: 0 }),
        }
    }

    /// A word nobody quoted. The shape every token had before this module existed.
    ///
    /// Name: provisional.
    pub fn bare(text: &'a [u8]) -> Self {
        Word {
            text,
            quoted: false,
        }
    }

    /// The bytes the word designates: the span between the quotes, or the whole token when it had
    /// none. Always a slice of the line.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn text(&self) -> &'a [u8] {
        self.text
    }

    /// Whether quotes were what made this word a word. A quoted word is never a pattern, whatever
    /// bytes are in it.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn is_quoted(&self) -> bool {
        self.quoted
    }
}

/// **Read the token starting at `line[i]`, quotes included, and say where it ends.**
///
/// Used where a scanner is already mid-line and cannot re-tokenize: a redirection's name
/// ([`crate::line::split`]) and a builtin's first word. It stops at the first bare byte that
/// `stop` says ends a token, which lets the redirection scanner stop at an operator and the
/// first-word scanner stop at whitespace only.
///
/// The returned index is one past the token. An unterminated quote runs to the end of the line and
/// is [`Error::UnclosedQuote`] when [`Word::read`] looks at it, so this function does not have to
/// decide anything.
///
/// Name: ratified 2026-11-20 (UTC).
#[must_use]
pub(crate) fn token_end(line: &[u8], i: usize, stop: impl Fn(u8) -> bool) -> usize {
    let mut c = Cursor::new();
    let mut j = i;
    while j < line.len() {
        if !c.is_open() && stop(line[j]) {
            break;
        }
        c.step(line[j]);
        j += 1;
    }
    j
}

#[cfg(kani)]
mod verification;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_with_no_quote_in_it_is_the_word_it_always_was() {
        for t in [&b"report.txt"[..], b"*.txt", b"--mem", b"a\\b", b""] {
            let w = Word::read(t).expect("no quotes to get wrong");
            assert_eq!(w.text, t);
            assert!(!w.quoted, "{:?} was not quoted", core::str::from_utf8(t));
        }
    }

    #[test]
    fn a_wholly_quoted_word_is_the_span_between_the_quotes() {
        assert_eq!(Word::read(b"'my notes.txt'").unwrap().text, b"my notes.txt");
        assert_eq!(
            Word::read(b"\"my notes.txt\"").unwrap().text,
            b"my notes.txt"
        );
        // The empty word, which is a word: `echo ""` prints nothing and is not `echo` with no
        // operand. Whether anything downstream can *use* it is the manifest's question.
        assert_eq!(Word::read(b"''").unwrap().text, b"");
        assert!(Word::read(b"''").unwrap().quoted);
    }

    #[test]
    fn the_other_quote_is_an_ordinary_byte_inside_a_quoted_word() {
        // The whole of what the two forms differ in today.
        assert_eq!(Word::read(b"\"it's\"").unwrap().text, b"it's");
        assert_eq!(Word::read(b"'say \"hi\"'").unwrap().text, b"say \"hi\"");
    }

    /// **A pattern that was quoted is not a pattern**, which is the flag's whole job: it is what
    /// makes `rm "*.txt"` designate one name and `rm *.txt` designate a set.
    #[test]
    fn quoting_is_carried_because_it_decides_what_the_word_designates() {
        assert!(Word::read(b"'*.txt'").unwrap().quoted);
        assert!(!Word::read(b"*.txt").unwrap().quoted);
        // And the text is the same either way, which is the point: nothing was rewritten.
        assert_eq!(
            Word::read(b"'*.txt'").unwrap().text,
            Word::read(b"*.txt").unwrap().text
        );
    }

    #[test]
    fn a_quote_that_never_closes_is_refused() {
        assert_eq!(
            Word::read(b"'my notes.txt"),
            Err(Error::UnclosedQuote { offset: 0 })
        );
        assert_eq!(
            Word::read(b"\"abc"),
            Err(Error::UnclosedQuote { offset: 0 })
        );
        assert_eq!(Word::read(b"'"), Err(Error::UnclosedQuote { offset: 0 }));
    }

    /// The corner this design costs, refused loudly rather than misread. Joining `a` and `b c` into
    /// one word means building a byte string, and every token here is a slice of the line.
    #[test]
    fn pieces_are_never_joined() {
        assert_eq!(
            Word::read(b"a\"b\""),
            Err(Error::PartlyQuoted { offset: 1 })
        );
        assert_eq!(
            Word::read(b"\"a\"b"),
            Err(Error::PartlyQuoted { offset: 2 })
        );
        assert_eq!(
            Word::read(b"'it''s'"),
            Err(Error::PartlyQuoted { offset: 3 })
        );
        // A bare word carrying a stray quote is the same mistake seen from the other side.
        assert_eq!(Word::read(b"don't"), Err(Error::PartlyQuoted { offset: 3 }));
    }

    #[test]
    fn a_cursor_reports_quoted_bytes_as_not_bare() {
        let mut c = Cursor::new();
        let mut bare = Vec::new();
        for &b in b"a'b'c" {
            bare.push(c.step(b));
        }
        // `a` and `c` are bare; the quotes and the `b` between them are not.
        assert_eq!(bare, [true, false, false, false, true]);
        assert!(!c.is_open());
    }

    #[test]
    fn a_span_stops_at_a_bare_delimiter_and_not_at_a_quoted_one() {
        let line = b"date > 'my out.txt' extra";
        let at = 7;
        let end = token_end(line, at, |b| b.is_ascii_whitespace());
        assert_eq!(&line[at..end], b"'my out.txt'");
        // ... and the same scan on a bare word stops at the first space.
        let line = b"date > my out.txt";
        let end = token_end(line, 7, |b| b.is_ascii_whitespace());
        assert_eq!(&line[7..end], b"my");
    }

    extern crate std;
    use std::vec::Vec;
}
