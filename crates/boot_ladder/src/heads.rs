//! **The heads of the boot's console lines**, each the system's name followed by a fixed shape.
//!
//! A system builds one [`Heads`] from its name, and the program that prints a line and every
//! program that reads it take the line's [`Head`] from it, so both sides hold the same bytes. A
//! [`Head`] is two borrowed pieces, the name and the shape, and nothing here allocates: it prints
//! through `Display` and matches a line in place.
//!
//! Name: provisional. A child named for what it holds, so the crate root is an index (§282 (when a
//! file is split, the parent becomes an index)).

use core::fmt;
use core::ops::Range;

/// **Every head a system prints, built from the system's name.**
///
/// The shapes are fixed here; only the name before them is the caller's. With the name `example`,
/// [`banner`](Heads::banner) is `example on ` and [`self_test`](Heads::self_test) is
/// `example self-test: `.
///
/// # Examples
///
/// The program that prints a line and the program that reads it build the same heads:
///
/// ```
/// use boot_ladder::Heads;
///
/// const HEADS: Heads<'static> = Heads::new("example");
///
/// // The printer.
/// let line = format!("{}aarch64, 4 processor(s)", HEADS.machine());
/// assert_eq!(line, "example machine: aarch64, 4 processor(s)");
///
/// // A reader of the same system's log.
/// let tail = HEADS.machine().strip_prefix_of(&line);
/// assert_eq!(tail, Some("aarch64, 4 processor(s)"));
/// ```
///
/// Name: provisional.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Heads<'a> {
    system: &'a str,
}

impl<'a> Heads<'a> {
    /// The heads of the system called `system`, the word every one of its heads begins with.
    ///
    /// # Panics
    ///
    /// When `system` is empty, or holds white space or a control character: a head is matched
    /// anywhere in a line, so its name must be one word. In a `const` the panic stops the build.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn new(system: &'a str) -> Self {
        assert!(!system.is_empty(), "a system name is empty");
        assert!(
            is_one_word(system.as_bytes()),
            "a system name holds white space or a control character"
        );
        Self { system }
    }

    /// **The system's name**, as [`new`](Heads::new) took it: the word every head begins with.
    ///
    /// The name of this method is provisional.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn system(&self) -> &'a str {
        self.system
    }

    const fn head(&self, shape: &'static str) -> Head<'a> {
        Head {
            system: self.system,
            shape,
        }
    }

    /// **The earliest line: `<system> on <architecture> (...)`.**
    ///
    /// Printed by the kernel as the first thing after the console starts, on every architecture.
    /// It says the console works and it says nothing else, which is exactly the claim wanted at
    /// first light on a board where the console is the thing in doubt. Its tail is free text: a
    /// reader takes the architecture from [`machine`](Heads::machine)'s tail.
    ///
    /// Deliberately generic across architectures: a recognizer that knew only one board's wording
    /// would report a healthy board of another kind as never having booted.
    ///
    /// Name: ratified 2026-11-19 (UTC), block 1078.
    #[must_use]
    pub const fn banner(&self) -> Head<'a> {
        self.head(" on ")
    }

    /// **The machine description finished: `<system> machine: <arch>, <n> processor(s), ...`.**
    ///
    /// Printed by the kernel as the **last** line of its machine description, and that position is
    /// the point: reaching it means the whole description printed, which is the claim a ladder rung
    /// should make. A header would only have meant the block started.
    ///
    /// Name: ratified 2026-11-19 (UTC), block 1078.
    #[must_use]
    pub const fn machine(&self) -> Head<'a> {
        self.head(" machine: ")
    }

    /// **The self-test verdict: `<system> self-test: v1 15 of 15 passed`, `... , 2 absent: <names>`,
    /// or `... , 1 FAILED: <names>`.**
    ///
    /// Printed by the userspace self-test program once it has run its checks on top of the
    /// kernel's; the kernel prints it itself only when it has no such program to hand the rest to.
    /// [`crate::verdict::Verdict`] renders it. The counts are there on success as well as on
    /// failure, so that "ran nothing and passed" is distinguishable from "ran the set and passed".
    ///
    /// Name: ratified 2026-11-19 (UTC), block 1078.
    #[must_use]
    pub const fn self_test(&self) -> Head<'a> {
        self.head(" self-test: ")
    }

    /// **The head of the line naming a thread the self-test kills on purpose**, before its death
    /// is taken: `<system> self-test subject: thread 19, which the userspace check kills on
    /// purpose`.
    ///
    /// Deliberately not [`self_test`](Heads::self_test) with more after it: a matcher that finds
    /// the verdict by its head must not find this line. [`crate::verdict::SubjectLine`] renders it
    /// and [`SubjectLine::thread_in`](crate::verdict::SubjectLine::thread_in) reads it back.
    ///
    /// Name: ratified 2026-11-19 (UTC), block 1078.
    #[must_use]
    pub const fn self_test_subject(&self) -> Head<'a> {
        self.head(" self-test subject: thread ")
    }

    /// **The kernel's own stages ran to their end**: `<system>: the capability core runs on
    /// <arch>.`
    ///
    /// Printed by the kernel on every architecture after its own self-test checks, just before it
    /// hands over to the first program, so it says the machine was described and the kernel's half
    /// of [`SELF_TEST_CHECKS`](crate::SELF_TEST_CHECKS) ran. The
    /// [`self_test`](Heads::self_test) verdict follows it and says whether they passed.
    ///
    /// Name: ratified 2026-11-19 (UTC), block 1078.
    #[must_use]
    pub const fn core_runs(&self) -> Head<'a> {
        self.head(": the capability core runs on ")
    }

    /// **Userspace is up and the shell is offering a prompt**: the shell's first line,
    /// `<system> capability shell`.
    ///
    /// The shell prints this immediately before its first `$ `, and a period after it that is not
    /// part of the head. It is the terminal state of a default boot: nothing halts, and the shell
    /// rather than a halt is the signal that the boot finished. Match it whole, without the period.
    ///
    /// See the crate's `BUGS` for why the banner and not the prompt itself.
    ///
    /// Name: ratified 2026-11-19 (UTC), block 1078.
    #[must_use]
    pub const fn shell_banner(&self) -> Head<'a> {
        self.head(" capability shell")
    }

    /// **The kernel is holding the screen open for a host that wants to photograph it**, and will
    /// clear it as soon as one byte comes back on the serial line.
    ///
    /// Not a rung, but a line two binaries agree on: the kernel prints it when its boot command
    /// line asks it to hold, and a host that wants a screendump waits for it, takes the dump and
    /// answers. A boot that was not asked to hold never prints it.
    ///
    /// Name: ratified 2026-11-19 (UTC), block 1078.
    #[must_use]
    pub const fn screen_held(&self) -> Head<'a> {
        self.head(" screen: held for the host; ")
    }
}

/// **One head: the system's name, then the line's fixed shape.**
///
/// Prints as the two pieces back to back. A reader matches it with [`find_in`](Head::find_in),
/// [`is_in`](Head::is_in) or [`strip_prefix_of`](Head::strip_prefix_of), each of which answers
/// exactly as the same `str` method would for the two pieces joined.
///
/// Name: provisional.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Head<'a> {
    system: &'a str,
    shape: &'static str,
}

impl<'a> Head<'a> {
    /// **The byte range of the first place `text` holds this head**, or `None` when it holds none.
    /// The tail a reader parses starts at the range's end.
    ///
    /// It reads a whole transcript as well as one line: the search walks the text once, keyed on
    /// the shape's first byte.
    ///
    /// # Examples
    ///
    /// ```
    /// use boot_ladder::Heads;
    ///
    /// let head = Heads::new("example").banner();
    /// // A serial link put a corrupted byte before the head.
    /// let line = "\u{fffd}example on riscv64 (sv39)";
    /// let found = head.find_in(line).expect("the line holds the banner");
    /// assert_eq!(&line[found.end..], "riscv64 (sv39)");
    /// assert_eq!(head.find_in("an example of nothing"), None);
    /// ```
    ///
    /// Name: provisional.
    #[must_use]
    pub fn find_in(&self, text: &str) -> Option<Range<usize>> {
        self.find_in_bytes(text.as_bytes())
    }

    /// Whether `text` holds this head anywhere.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn is_in(&self, text: &str) -> bool {
        self.find_in(text).is_some()
    }

    /// **`text` after this head**, when `text` begins with it, or `None`.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn strip_prefix_of<'t>(&self, text: &'t str) -> Option<&'t str> {
        text.strip_prefix(self.system)?.strip_prefix(self.shape)
    }

    /// **[`find_in`](Head::find_in) over bytes**, for a reader whose console delivers bytes that
    /// are not always UTF-8 and that has no allocator to convert them. It answers as `find_in`
    /// does for the same text.
    ///
    /// The name of this method is provisional.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn find_in_bytes(&self, text: &[u8]) -> Option<Range<usize>> {
        let (system, shape) = (self.system.as_bytes(), self.shape.as_bytes());
        // Every shape is non-empty, so the search keys on the shape and then looks back for the
        // name. The first shape with the name before it is the earliest head, since the name's
        // length is fixed.
        let last = text.len().checked_sub(shape.len())?;
        (system.len()..=last)
            .find(|&at| {
                text[at] == shape[0]
                    && text[at..].starts_with(shape)
                    && text[..at].ends_with(system)
            })
            .map(|at| at - system.len()..at + shape.len())
    }

    /// Whether the bytes `text` hold this head anywhere, as [`is_in`](Head::is_in) answers for
    /// text.
    ///
    /// The name of this method is provisional.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn is_in_bytes(&self, text: &[u8]) -> bool {
        self.find_in_bytes(text).is_some()
    }

    /// **The bytes `text` after this head**, when `text` begins with it, or `None`, as
    /// [`strip_prefix_of`](Head::strip_prefix_of) answers for text.
    ///
    /// The name of this method is provisional.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn strip_prefix_of_bytes<'t>(&self, text: &'t [u8]) -> Option<&'t [u8]> {
        text.strip_prefix(self.system.as_bytes())?
            .strip_prefix(self.shape.as_bytes())
    }

    /// **The two pieces, in the order they print**: the system's name, then the shape. For a
    /// printer with no formatter, which writes each in turn.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn parts(&self) -> [&'a str; 2] {
        [self.system, self.shape]
    }
}

impl fmt::Display for Head<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.system)?;
        f.write_str(self.shape)
    }
}

/// **Whether `name` holds no white space and no control character**, in a `const fn`, where
/// `char::is_control` cannot be called. A code point of four bytes is neither, so only the first
/// three bytes' worth of a code point is decoded.
const fn is_one_word(name: &[u8]) -> bool {
    let mut rest = name;
    while let [lead, ..] = *rest {
        let (code, length) = match lead {
            0x00..=0x7F => (lead as u32, 1),
            0xC0..=0xDF => ((((lead & 0x1F) as u32) << 6) + continuation(rest, 1), 2),
            0xE0..=0xEF => (
                (((lead & 0x0F) as u32) << 12)
                    + (continuation(rest, 1) << 6)
                    + continuation(rest, 2),
                3,
            ),
            _ => (0x1_0000, 4),
        };
        let Some(c) = char::from_u32(code) else {
            return false;
        };
        if c.is_whitespace() || matches!(code, 0x00..=0x1F | 0x7F..=0x9F) {
            return false;
        }
        rest = rest.split_at(length).1;
    }
    true
}

/// The six payload bits of the continuation byte at `at` in `bytes`.
const fn continuation(bytes: &[u8], at: usize) -> u32 {
    (bytes[at] & 0x3F) as u32
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::format;
    use std::string::String;

    use super::*;

    const HEADS: Heads<'static> = Heads::new("example");

    fn all(heads: Heads<'_>) -> [Head<'_>; 7] {
        [
            heads.banner(),
            heads.machine(),
            heads.self_test(),
            heads.self_test_subject(),
            heads.core_runs(),
            heads.shell_banner(),
            heads.screen_held(),
        ]
    }

    /// Each head prints the caller's name and then its shape.
    #[test]
    fn a_head_prints_the_system_name_then_its_shape() {
        let printed = all(HEADS).map(|h| format!("{h}"));
        assert_eq!(
            printed,
            [
                "example on ",
                "example machine: ",
                "example self-test: ",
                "example self-test subject: thread ",
                "example: the capability core runs on ",
                "example capability shell",
                "example screen: held for the host; ",
            ]
        );
        for head in all(HEADS) {
            assert_eq!(head.parts().concat(), format!("{head}"));
        }
    }

    /// The three matchers answer as `str`'s methods do for the joined head, including where a
    /// name overlaps itself and where the name appears earlier without its shape.
    #[test]
    fn the_three_readers_agree_with_the_joined_string() {
        let texts = [
            "",
            "example on riscv64",
            "  example on riscv64",
            "example example on x",
            "exampleexample self-test: v1 3 of 3 passed",
            "\u{fffd}example machine: aarch64, 4 processor(s)",
            "example: the capability core runs on x86_64.",
            "example capability shell. naming a resource",
            "example self-test subject: thread 19, which the userspace check kills on purpose",
            "example screen: held for the host; send any byte",
            "nothing here",
            "example",
        ];
        for system in ["example", "aa", "a", "\u{e9}t\u{e9}", "\u{1f600}"] {
            let heads = Heads::new(system);
            for head in all(heads) {
                let joined: String = format!("{head}");
                for base in texts {
                    for text in [String::from(base), base.replace("example", system)] {
                        let want = text.find(&joined).map(|at| at..at + joined.len());
                        assert_eq!(head.find_in(&text), want, "{joined:?} in {text:?}");
                        assert_eq!(head.is_in(&text), text.contains(&joined));
                        assert_eq!(head.strip_prefix_of(&text), text.strip_prefix(&joined));
                        let bytes = text.as_bytes();
                        assert_eq!(head.find_in_bytes(bytes), want, "{joined:?} in {text:?}");
                        assert_eq!(head.is_in_bytes(bytes), text.contains(&joined));
                        assert_eq!(
                            head.strip_prefix_of_bytes(bytes),
                            text.strip_prefix(&joined).map(str::as_bytes)
                        );
                    }
                }
            }
        }
        let doubled = Heads::new("aa").banner();
        assert_eq!(doubled.find_in("aaa on "), Some(1..7));
    }

    /// The byte matchers read past bytes that are not UTF-8, which a corrupted serial link
    /// delivers, and find the head after them.
    #[test]
    fn the_byte_readers_take_bytes_that_are_not_text() {
        let line = b"\xff\xfeexample self-test: 3 of 3 passed\xc0";
        let head = HEADS.self_test();
        assert_eq!(head.find_in_bytes(line), Some(2..21));
        assert!(head.is_in_bytes(line));
        assert!(!head.is_in_bytes(b"\xffexample self-test:"));
        assert_eq!(
            head.strip_prefix_of_bytes(&line[2..]),
            Some(&b"3 of 3 passed\xc0"[..])
        );
        assert_eq!(head.strip_prefix_of_bytes(line), None);
    }

    /// The heads give back the name they were built from.
    #[test]
    fn the_heads_keep_their_system_name() {
        assert_eq!(HEADS.system(), "example");
        assert_eq!(Heads::new("\u{e9}t\u{e9}").system(), "\u{e9}t\u{e9}");
    }

    /// A name that is not one word is refused, whatever kind of space or control splits it.
    #[test]
    fn a_name_that_is_not_one_word_is_refused() {
        for name in [
            "",
            " ",
            "a b",
            "a\tb",
            "a\n",
            "\0",
            "a\u{7f}",
            "a\u{85}",
            "a\u{9f}",
            "a\u{a0}",
            "a\u{2003}b",
            "a\u{3000}",
        ] {
            let refused = std::panic::catch_unwind(|| Heads::new(name)).is_err();
            assert!(refused, "{name:?}");
        }
        for name in ["a", "a-b", "a_b", "\u{a1}", "\u{e9}", "\u{1f600}"] {
            let accepted = std::panic::catch_unwind(|| Heads::new(name)).is_ok();
            assert!(accepted, "{name:?}");
        }
    }

    /// Each byte of a code point counts at its own weight. Every name here is refused or accepted
    /// by its whole code point, and a decoding that shifted, dropped or mixed a byte's bits would
    /// land on a different one: `\u{c9}`'s low bits alone are a tab, `\u{3020}`'s are a space and
    /// `\u{205f}`'s middle bits are what make it white space.
    #[test]
    fn each_byte_of_a_code_point_counts() {
        for name in [
            "\u{1f}", "\u{20}", "\u{7f}", "\u{85}", "\u{9f}", "\u{a0}", "\u{1680}", "\u{205f}",
        ] {
            assert!(!is_one_word(name.as_bytes()), "{name:?}");
        }
        for name in [
            "\u{7e}",
            "\u{a1}",
            "\u{c9}",
            "\u{7ff}",
            "\u{3020}",
            "\u{fffd}",
            "\u{1f600}",
        ] {
            assert!(is_one_word(name.as_bytes()), "{name:?}");
        }
    }

    /// Every head but the shell banner ends in a space or punctuation, the boundary a reader
    /// matches on; the banner is matched whole.
    #[test]
    fn every_head_but_the_shell_banner_ends_on_a_boundary() {
        for head in all(HEADS) {
            let last = format!("{head}").chars().last().unwrap();
            assert_eq!(
                last.is_alphanumeric(),
                head == HEADS.shell_banner(),
                "{head:?} ends wrongly"
            );
        }
    }

    /// No head is inside another, so a reader that finds one never finds it in another rung's line.
    #[test]
    fn no_head_is_inside_another() {
        for (i, a) in all(HEADS).iter().enumerate() {
            for (k, b) in all(HEADS).iter().enumerate() {
                assert!(i == k || !a.is_in(&format!("{b}")), "{a} is inside {b}");
            }
        }
    }
}
