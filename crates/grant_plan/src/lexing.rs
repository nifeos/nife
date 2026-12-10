//! **The small text helpers every parser here shares**: whether a name can travel as a grant,
//! trimming, splitting off a word, and reading a number.
//!
//! Name: provisional (lane maintainer/split-parents-to-zero, 2026-10-13 UTC).

use super::*;

/// The longest file name the shell can name and grant. Duplicated from
/// `caretaker_start_conventions::grant::MAXIMUM_NAME_BYTES` rather than imported, because `grant_plan` is the
/// shell's parser and must not depend on the filesystem contract to check a command line; a
/// consumer that links both pins the pair together, so a change to one without the other fails
/// on the host in milliseconds.
///
/// One limit under three names: [`expansion::MAXIMUM_NAME_BYTES`](crate::expansion::MAXIMUM_NAME_BYTES)
/// and [`navigation::MAXIMUM_NAME_BYTES`](crate::navigation::MAXIMUM_NAME_BYTES) are this
/// constant, each named for the module that reads it.
///
/// Name: ratified 2026-11-20 (UTC).
pub const MAXIMUM_FILE_NAME_BYTES: usize = 252;

/// **The longest name two `START` argument words carry**: sixteen bytes, duplicated from
/// `caretaker_start_conventions::grant::MAXIMUM_WORDS_NAME_BYTES` for [`MAXIMUM_FILE_NAME_BYTES`]'s
/// reason and pinned the same way. A name the shell sends that way is held to it at the prompt: an identity `user` names, and
/// the name `vouch` records.
///
/// Name: ratified 2026-11-20 (UTC).
pub const MAXIMUM_WORDS_NAME_BYTES: usize = 16;

/// **Whether a name can travel as a grant at all**: the one rule for a name in this crate, which
/// [`navigation::is_valid_component`](crate::navigation::is_valid_component) applies to each
/// component of a path, so a name a pattern matched and the same name typed in full are held to the
/// same rule.
///
/// A name is one component of at most [`MAXIMUM_FILE_NAME_BYTES`] bytes. It is not empty, not `.`
/// or `..`, and holds no `/`, `\`, `:` or zero byte. These are the bytes a file system server
/// refuses in a name, so the shell refuses them at the prompt rather than send a request it knows
/// will fail.
///
/// Name: ratified 2026-11-20 (UTC).
#[must_use]
pub fn is_valid_file_name(name: &[u8]) -> bool {
    // One pass for every refused byte: `contains` searches with memchr, too costly for the proofs.
    !name.is_empty()
        && name.len() <= MAXIMUM_FILE_NAME_BYTES
        && name != b"."
        && name != b".."
        && !name.iter().any(|&b| matches!(b, b'/' | b'\\' | b':' | 0))
}

/// Split off the first whitespace-delimited word; return `(word, rest)` where `rest` keeps its
/// internal spacing (so `echo` can print it verbatim). The word keeps its quotes if it had any;
/// [`parse`] takes them off, because whether the word is a builtin is a question about what it
/// says rather than about how it was spelled.
pub(crate) fn split_first_word(s: &[u8]) -> (&[u8], &[u8]) {
    let mut i = word::token_end(s, 0, |b| b.is_ascii_whitespace());
    let word = &s[..i];
    while i < s.len() && s[i].is_ascii_whitespace() {
        i += 1;
    }
    (word, &s[i..])
}

/// Parse a base-10 `u64`. `None` for empty or any non-digit byte, so `--mem twelve` is a missing
/// grant rather than a silent zero.
pub(crate) fn parse_u64(s: &[u8]) -> Option<u64> {
    if s.is_empty() {
        return None;
    }
    let mut v: u64 = 0;
    for &b in s {
        if !b.is_ascii_digit() {
            return None;
        }
        v = v.checked_mul(10)?.checked_add((b - b'0') as u64)?;
    }
    Some(v)
}
