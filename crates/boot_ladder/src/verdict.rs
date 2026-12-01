//! **The self-test's tally and the lines it prints**, shared by its two halves: the kernel, which
//! runs the checks of its own internals, and a user program that runs the checks that need one.
//! Both print through this code, so a check line and the verdict read the same whichever half
//! printed them.
//!
//! Name: provisional, minted 2026-11-10 (UTC) by lane
//! `milestone/1063-the-boot-self-test-spawns-from-userspace`, for what the module renders.

use core::fmt;

use crate::{
    EARLIER_SELF_TEST_CHECK_COUNTS, Heads, SELF_TEST_ABSENT, SELF_TEST_CHECKS, SELF_TEST_FAILED,
};

/// How many checks there are: the length of [`SELF_TEST_CHECKS`].
///
/// Name: provisional.
pub const SELF_TEST_CHECK_COUNT: usize = SELF_TEST_CHECKS.len();

/// **The version of the verdict's grammar**, which the verdict prints as `v1` before its counts.
/// A reader reads this version only and refuses any other
/// ([`ErrorKind::UnsupportedVersion`]), so a later writer that changes the grammar is refused by
/// name rather than misread.
///
/// The name of this constant and the spelling of the token are provisional.
///
/// Name: provisional.
pub const VERSION: usize = 1;

// The tally is three bitmasks over the list, one bit per check, and its packed form puts the three
// in one word, [`PACKED_FIELD_BITS`] each.
const _: () = assert!(SELF_TEST_CHECK_COUNT <= PACKED_FIELD_BITS as usize);

/// **How many bits each of the three masks takes in [`Tally::to_packed`]'s word.** Three fields of
/// 21 fit 63 bits, so the list can grow to 21 checks before the packed form must change.
///
/// Name: provisional.
pub const PACKED_FIELD_BITS: u32 = 21;

/// **One check on [`SELF_TEST_CHECKS`].** Only [`check`] and [`Check::all`] make one, so a
/// check the list does not name cannot record an outcome or print a line.
///
/// The name of this type is provisional.
///
/// Name: provisional.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Check {
    index: usize,
}

impl Check {
    /// **Every check on the list, in list order**, for a caller that walks them all.
    ///
    /// The name of this function is provisional.
    ///
    /// Name: provisional.
    pub fn all() -> impl Iterator<Item = Self> + Clone {
        (0..SELF_TEST_CHECK_COUNT).map(|index| Self { index })
    }

    /// **The check's name**, as [`SELF_TEST_CHECKS`] spells it.
    ///
    /// The name of this method is provisional.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn name(self) -> &'static str {
        SELF_TEST_CHECKS[self.index]
    }

    /// The check's bit in each of the tally's masks.
    const fn bit(self) -> u64 {
        1 << self.index
    }
}

/// **The check called `name` on [`SELF_TEST_CHECKS`].** Evaluated in a `const`, an unlisted name
/// is a compile error, so a check the list does not name cannot record an outcome at all:
/// `const { boot_ladder::verdict::check("timer") }`.
///
/// # Panics
///
/// When `name` is not on the list, which in a `const` stops the build.
///
/// Name: provisional (milestone 1063 (the boot self-test's spawning checks run from userspace)'s lane, 2026-11-10 UTC).
#[must_use]
pub const fn check(name: &str) -> Check {
    let mut rest = SELF_TEST_CHECKS;
    let mut index = 0;
    while let [first, ref tail @ ..] = *rest {
        if strings_are_equal(first, name) {
            return Check { index };
        }
        rest = tail;
        index += 1;
    }
    panic!("not a check in boot_ladder::SELF_TEST_CHECKS");
}

/// `a == b` in a `const fn`, where `PartialEq` on `str` cannot be called.
const fn strings_are_equal(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// **What one check came to.** A later version may add an outcome, so a `match` on it needs a
/// wildcard arm.
///
/// Name: provisional (milestone 1063's lane, 2026-11-10 UTC).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Outcome {
    /// It ran and its claim held.
    Passed,
    /// It ran and its claim did not hold, or it could not run on a machine that has the device.
    Failed,
    /// The machine has nothing for it to test (`boot_ladder::SELF_TEST_ABSENT`).
    Absent,
}

impl Outcome {
    /// **The word a [`CheckLine`] prints for this outcome**: `ok`, `FAILED` or `absent`.
    ///
    /// The name of this method is provisional.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Passed => "ok",
            Self::Failed => "FAILED",
            Self::Absent => "absent",
        }
    }
}

/// **The running tally**: which checks passed, failed or were absent, one bit each, by place in
/// [`SELF_TEST_CHECKS`]. No allocation, because a self-test that could fail to report by running
/// out of memory would report on the wrong thing.
///
/// The kernel records its half and hands the three words on ([`to_words`](Tally::to_words)); the
/// user program reads them back ([`from_words`](Tally::from_words)), records the rest and prints
/// the verdict.
///
/// # Examples
///
/// ```
/// use boot_ladder::Heads;
/// use boot_ladder::verdict::{Outcome, Tally, check};
///
/// // The kernel's half.
/// let mut kernel = Tally::new();
/// kernel.record(const { check("timer") }, Outcome::Passed);
/// kernel.record(const { check("clock") }, Outcome::Absent);
///
/// // The user program's half, from the words the kernel handed over.
/// let mut tally = Tally::from_words(kernel.to_words());
/// tally.record(const { check("userspace") }, Outcome::Failed);
/// assert!(tally.is_recorded(const { check("timer") }));
///
/// // Every check nobody recorded fails by name before the verdict prints.
/// let unrecorded = tally.fail_unrecorded().count();
/// let line = tally.verdict(Heads::new("example")).to_string();
/// assert!(line.starts_with("example self-test: v1 1 of 15 passed, 1 absent: clock, 13 FAILED: "));
/// # assert_eq!(unrecorded, 12);
/// ```
///
/// Name: provisional (milestone 1063's lane, 2026-11-10 UTC).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Tally {
    passed: u64,
    failed: u64,
    absent: u64,
}

impl Tally {
    /// A tally with nothing recorded.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            passed: 0,
            failed: 0,
            absent: 0,
        }
    }

    /// Record `check`'s outcome. A second record of the same check replaces the first.
    ///
    /// Name: provisional.
    pub fn record(&mut self, check: Check, outcome: Outcome) {
        let bit = check.bit();
        self.passed &= !bit;
        self.failed &= !bit;
        self.absent &= !bit;
        match outcome {
            Outcome::Passed => self.passed |= bit,
            Outcome::Failed => self.failed |= bit,
            Outcome::Absent => self.absent |= bit,
        }
    }

    /// Whether `check` has an outcome yet.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn is_recorded(&self, check: Check) -> bool {
        let bit = check.bit();
        self.passed & bit != 0 || self.failed & bit != 0 || self.absent & bit != 0
    }

    /// **Fail every listed check that recorded nothing, and return them**, for the caller to print
    /// a line for each before the verdict. The total is the list's length, not how many checks
    /// ran, so a check that never ran reads as `FAILED` by name on every architecture.
    ///
    /// Name: provisional.
    pub fn fail_unrecorded(&mut self) -> impl Iterator<Item = Check> + use<> {
        let missing = !(self.passed | self.failed | self.absent) & all_checks();
        self.failed |= missing;
        checks_in(missing)
    }

    /// The tally as the three words the kernel hands over: passed, failed, absent.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn to_words(&self) -> [u64; 3] {
        [self.passed, self.failed, self.absent]
    }

    /// A tally from [`to_words`](Tally::to_words)'s three words. Bits past the list are dropped,
    /// and a bit set in more than one word keeps the worst: failed, then absent, then passed.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn from_words(words: [u64; 3]) -> Self {
        let failed = words[1] & all_checks();
        let absent = words[2] & all_checks() & !failed;
        let passed = words[0] & all_checks() & !failed & !absent;
        Self {
            passed,
            failed,
            absent,
        }
    }

    /// **The tally in one word**: passed in the low [`PACKED_FIELD_BITS`] bits, failed in the next,
    /// absent in the next. The form a one-word message carries, such as the one in which the user
    /// program sends its tally back to the kernel with the verdict.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn to_packed(&self) -> u64 {
        self.passed | (self.failed << PACKED_FIELD_BITS) | (self.absent << (2 * PACKED_FIELD_BITS))
    }

    /// A tally from [`to_packed`](Tally::to_packed)'s word, checked as
    /// [`from_words`](Tally::from_words) checks: bits past the list are dropped, and a check claimed
    /// twice keeps the worst outcome.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn from_packed(word: u64) -> Self {
        let field = (1u64 << PACKED_FIELD_BITS) - 1;
        Self::from_words([
            word & field,
            (word >> PACKED_FIELD_BITS) & field,
            (word >> (2 * PACKED_FIELD_BITS)) & field,
        ])
    }

    /// The verdict line, without its newline, under `heads`'s [`self_test`](Heads::self_test)
    /// head: [`Verdict`]'s `Display`.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn verdict<'a>(&'a self, heads: Heads<'a>) -> Verdict<'a> {
        Verdict { tally: self, heads }
    }
}

/// Every listed check's bit.
const fn all_checks() -> u64 {
    if SELF_TEST_CHECK_COUNT == 64 {
        u64::MAX
    } else {
        (1u64 << SELF_TEST_CHECK_COUNT) - 1
    }
}

/// The checks whose bits are set in `mask`, in list order.
fn checks_in(mask: u64) -> impl Iterator<Item = Check> {
    Check::all().filter(move |check| mask & check.bit() != 0)
}

/// **The verdict line**: `<system> self-test: v1 9 of 15 passed, 4 absent: block_device
/// device_interrupt clock true_random_number_generator, 2 FAILED: exceptions userspace`.
///
/// `v1` is the grammar's [`VERSION`]. The counts are there on success as well as on failure, so
/// "ran nothing and passed" reads differently from "ran the set and passed". Absences come before
/// failures, so a matcher reading the names after `FAILED: ` to the end of the line reads only
/// failures. Names appear in list order. Built by `Display` rather than by joining, so nothing
/// allocates.
///
/// Name: provisional (milestone 1063's lane, 2026-11-10 UTC).
#[derive(Clone, Copy, Debug)]
pub struct Verdict<'a> {
    tally: &'a Tally,
    heads: Heads<'a>,
}

impl fmt::Display for Verdict<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let t = self.tally;
        let head = self.heads.self_test();
        let passed = t.passed.count_ones();
        write!(
            f,
            "{head}v{VERSION} {passed} of {SELF_TEST_CHECK_COUNT} passed"
        )?;
        if t.absent != 0 {
            write!(f, ", {} {SELF_TEST_ABSENT}", t.absent.count_ones())?;
            write_names(f, t.absent)?;
        }
        if t.failed != 0 {
            write!(f, ", {} {SELF_TEST_FAILED}", t.failed.count_ones())?;
            write_names(f, t.failed)?;
        }
        Ok(())
    }
}

/// Names separated by single spaces.
fn write_names(f: &mut fmt::Formatter<'_>, mask: u64) -> fmt::Result {
    for (i, check) in checks_in(mask).enumerate() {
        if i > 0 {
            f.write_str(" ")?;
        }
        f.write_str(check.name())?;
    }
    Ok(())
}

/// **One check's line**: `  self-test       : timer      ok      <detail>`, with `FAILED` or
/// `absent` in the outcome's place. The detail carries the numbers the check measured, because
/// `ok` alone tells a reader nothing they can act on when the next boot says `FAILED`.
///
/// Name: provisional (milestone 1063's lane, 2026-11-10 UTC).
#[derive(Clone, Copy, Debug)]
pub struct CheckLine<'a> {
    check: Check,
    outcome: Outcome,
    detail: fmt::Arguments<'a>,
}

impl<'a> CheckLine<'a> {
    /// **The line for `check`**, which came to `outcome`, with `detail`: the numbers it measured,
    /// or the reason it was absent.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn new(check: Check, outcome: Outcome, detail: fmt::Arguments<'a>) -> Self {
        Self {
            check,
            outcome,
            detail,
        }
    }
}

impl fmt::Display for CheckLine<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (name, word) = (self.check.name(), self.outcome.word());
        write!(
            f,
            "  self-test       : {name:<10} {word:<7} {}",
            self.detail
        )
    }
}

/// **A thread the self-test kills on purpose, named before its death is taken**:
/// `<system> self-test subject: thread 19, which the userspace check kills on purpose`.
///
/// The thread id is decimal, as the kernel prints it in its own report of the kill (`user thread
/// 19 killed: ...`), so a gate can match the two by number. A gate that fails on a killed thread
/// can exclude exactly the threads these lines name and fail every other kill;
/// [`thread_in`](SubjectLine::thread_in) reads the number back.
///
/// Name: provisional (milestone 1063's lane, 2026-11-11 UTC).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SubjectLine<'a> {
    heads: Heads<'a>,
    thread: u64,
    check: Check,
}

impl<'a> SubjectLine<'a> {
    /// **The line under `heads`** naming `thread`, the kernel's id for the thread that `check`
    /// kills.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn new(heads: Heads<'a>, thread: u64, check: Check) -> Self {
        Self {
            heads,
            thread,
            check,
        }
    }

    /// **The thread a subject line under `heads` names**, from anywhere in `line`, or `None` when
    /// `line` carries no such subject line.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn thread_in(heads: Heads<'_>, line: &str) -> Option<u64> {
        let at = heads.self_test_subject().find_in(line)?.end;
        let digits = line[at..]
            .find(|c: char| !c.is_ascii_digit())
            .map_or(&line[at..], |end| &line[at..at + end]);
        digits.parse().ok()
    }
}

impl fmt::Display for SubjectLine<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}{}, which the {} check kills on purpose",
            self.heads.self_test_subject(),
            self.thread,
            self.check.name()
        )
    }
}

/// **A verdict line's tail, read back**: the version, the counts and the two name lists that
/// follow the [`self_test`](Heads::self_test) head, in the grammar [`Verdict`] prints. Writer and
/// readers share this one grammar, so a change to a separator breaks the round-trip test here and
/// not a reader on a bench.
///
/// `v1 X of Y passed`, then optionally `, N absent: <names>`, then optionally `, M FAILED:
/// <names>`. Names are `[a-z0-9_]` words separated by single spaces. It borrows the line and
/// allocates nothing.
///
/// # Examples
///
/// A reader walking a transcript keeps the verdict lines, and fails a damaged one rather than
/// skipping it:
///
/// ```
/// use boot_ladder::Heads;
/// use boot_ladder::verdict::{Error, ParsedVerdict};
///
/// fn is_green(heads: Heads<'_>, transcript: &str) -> Result<bool, Error> {
///     let mut green = false;
///     for line in transcript.lines() {
///         if let Some(verdict) = ParsedVerdict::find_in(heads, line) {
///             let verdict = verdict?;
///             green = !verdict.is_red() && verdict.has_known_total();
///         }
///     }
///     Ok(green)
/// }
///
/// let heads = Heads::new("example");
/// let log = "example on x86_64 (qemu)\nexample self-test: v1 14 of 15 passed, 1 absent: clock\n";
/// assert_eq!(is_green(heads, log), Ok(true));
/// // A total the list never had is not green, however many passed.
/// assert_eq!(is_green(heads, "example self-test: v1 0 of 0 passed"), Ok(false));
/// // A damaged tail is a refusal that says where the reader stopped.
/// let refusal = is_green(heads, "example self-test: v1 14 of 15 pas").unwrap_err();
/// assert_eq!(refusal.offset(), 30);
/// ```
///
/// Name: provisional.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ParsedVerdict<'a> {
    passed: usize,
    total: usize,
    absent: Option<(usize, &'a str)>,
    failed: Option<(usize, &'a str)>,
}

impl<'a> ParsedVerdict<'a> {
    /// **The verdict `line` holds under `heads`**, found anywhere in the line (a serial link may
    /// put bytes before the head). `None` when the line has no verdict head; a refusal when it has
    /// the head and the tail after it is not the grammar, so a damaged verdict does not read as a
    /// boot that printed none.
    ///
    /// # Errors
    ///
    /// Each [`ErrorKind`] that [`parse`](ParsedVerdict::parse) returns, with the
    /// [`offset`](Error::offset) counted from the start of `line`.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn find_in(heads: Heads<'_>, line: &'a str) -> Option<Result<Self, Error>> {
        let at = heads.self_test().find_in(line)?.end;
        Some(Self::parse(&line[at..]).map_err(|refusal| refusal.after(at)))
    }

    /// **The verdict whose tail is `tail`**, the text after the head. Trailing white space is
    /// ignored. Any other tail that [`Verdict`] cannot print is refused, so an unfamiliar or
    /// damaged line is never reported as counts it did not print.
    ///
    /// # Errors
    ///
    /// The refusal's [`offset`](Error::offset) is the byte of `tail` where the reader stopped, and
    /// its [`kind`](Error::kind) is one of:
    ///
    /// - [`ErrorKind::MissingVersion`]: the tail does not open with `v` and a version.
    /// - [`ErrorKind::UnsupportedVersion`]: a version other than [`VERSION`].
    /// - [`ErrorKind::MissingCount`]: no digit where the grammar has a count.
    /// - [`ErrorKind::LeadingZero`]: a count of more than one digit that begins with `0`.
    /// - [`ErrorKind::CountTooLarge`]: a count that does not fit a `usize`.
    /// - [`ErrorKind::UnexpectedText`]: the grammar's fixed words (` of `, ` passed`, the spaces
    ///   after the version and a list's count) are not there.
    /// - [`ErrorKind::UnexpectedByteInNames`]: a name holds a byte that is not a lower-case ASCII
    ///   letter, a digit or an underscore.
    /// - [`ErrorKind::EmptyName`]: a name list is empty, or its names are not separated by single
    ///   spaces.
    /// - [`ErrorKind::CountMismatch`]: a list's count differs from the number of names after it.
    /// - [`ErrorKind::TrailingText`]: text follows the last list, or the lists are out of order.
    /// - [`ErrorKind::CountsExceedTotal`]: passed, absent and failed together exceed the total.
    ///
    /// Name: provisional.
    pub fn parse(tail: &'a str) -> Result<Self, Error> {
        let tail = tail.trim_ascii_end();
        let at = version(tail)?;
        let (passed, at) = count(tail, at)?;
        let at = word(tail, at, " of ")?;
        let total_at = at;
        let (total, at) = count(tail, at)?;
        let at = word(tail, at, " passed")?;
        let (absent, at) = match segment(tail, at, SELF_TEST_ABSENT)? {
            Some((count, names, end)) => (Some((count, names)), end),
            None => (None, at),
        };
        let (failed, at) = match segment(tail, at, SELF_TEST_FAILED)? {
            Some((count, names, end)) => (Some((count, names)), end),
            None => (None, at),
        };
        if at < tail.len() {
            return Err(Error::new(ErrorKind::TrailingText, at));
        }
        let verdict = Self {
            passed,
            total,
            absent,
            failed,
        };
        let counted = passed
            .checked_add(verdict.absent_count())
            .and_then(|sum| sum.checked_add(verdict.failed_count()));
        match counted {
            Some(counted) if counted <= total => Ok(verdict),
            _ => Err(Error::new(ErrorKind::CountsExceedTotal, total_at)),
        }
    }

    /// How many checks the verdict says passed.
    ///
    /// The name of this method is provisional.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn passed_count(&self) -> usize {
        self.passed
    }

    /// **How many checks the verdict counted**: [`SELF_TEST_CHECK_COUNT`] for a writer built from
    /// this list, and one of [`EARLIER_SELF_TEST_CHECK_COUNTS`] for an older one.
    ///
    /// The name of this method is provisional.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn total(&self) -> usize {
        self.total
    }

    /// **Whether the total is one a kernel ever counted against**: [`SELF_TEST_CHECK_COUNT`], or
    /// one of [`EARLIER_SELF_TEST_CHECK_COUNTS`] for an older kernel. A reader fails a verdict
    /// whose total is neither, so that `0 of 0 passed` does not read as green.
    ///
    /// The name of this method is provisional.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn has_known_total(&self) -> bool {
        self.total == SELF_TEST_CHECK_COUNT || EARLIER_SELF_TEST_CHECK_COUNTS.contains(&self.total)
    }

    /// How many checks the verdict says were absent: `0` when it has no absent list.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn absent_count(&self) -> usize {
        self.absent.map_or(0, |(count, _)| count)
    }

    /// How many checks the verdict says failed: `0` when it has no failed list.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn failed_count(&self) -> usize {
        self.failed.map_or(0, |(count, _)| count)
    }

    /// Whether the verdict carries a failed list, which is what makes it red.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn is_red(&self) -> bool {
        self.failed.is_some()
    }

    /// The names the verdict lists as absent, in the order printed.
    ///
    /// Name: provisional.
    pub fn absent_names(&self) -> impl Iterator<Item = &'a str> + use<'a> {
        list(self.absent)
    }

    /// The names the verdict lists as failed, in the order printed.
    ///
    /// Name: provisional.
    pub fn failed_names(&self) -> impl Iterator<Item = &'a str> + use<'a> {
        list(self.failed)
    }
}

/// The names of one list, which [`segment`] checked: non-empty and one space apart.
fn list(segment: Option<(usize, &str)>) -> impl Iterator<Item = &str> {
    let names = segment.map(|(_, names)| names);
    names.into_iter().flat_map(|names| names.split(' '))
}

/// The byte after the version token, `v1 `, which opens `tail`.
fn version(tail: &str) -> Result<usize, Error> {
    if !tail.starts_with('v') {
        return Err(Error::new(ErrorKind::MissingVersion, 0));
    }
    let (found, at) = count(tail, 1)?;
    if found != VERSION {
        return Err(Error::new(ErrorKind::UnsupportedVersion { found }, 1));
    }
    word(tail, at, " ")
}

/// The count at byte `at` of `tail` and the byte after it.
fn count(tail: &str, at: usize) -> Result<(usize, usize), Error> {
    let bytes = &tail.as_bytes()[at..];
    match leading_number(bytes) {
        Some((_, end)) if end > 1 && bytes[0] == b'0' => {
            Err(Error::new(ErrorKind::LeadingZero, at))
        }
        Some((value, end)) => Ok((value, at + end)),
        None if bytes.first().is_some_and(u8::is_ascii_digit) => {
            Err(Error::new(ErrorKind::CountTooLarge, at))
        }
        None => Err(Error::new(ErrorKind::MissingCount, at)),
    }
}

/// The byte after `fixed`, which the grammar puts at byte `at` of `tail`.
fn word(tail: &str, at: usize, fixed: &str) -> Result<usize, Error> {
    if tail.as_bytes()[at..].starts_with(fixed.as_bytes()) {
        Ok(at + fixed.len())
    } else {
        Err(Error::new(ErrorKind::UnexpectedText, at))
    }
}

/// The value of the decimal number `bytes` begins with and where it ends, or `None` when it begins
/// with no digit or the number does not fit.
fn leading_number(bytes: &[u8]) -> Option<(usize, usize)> {
    let mut value = 0usize;
    let mut end = 0;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        value = value
            .checked_mul(10)?
            .checked_add(usize::from(bytes[end] - b'0'))?;
        end += 1;
    }
    (end > 0).then_some((value, end))
}

/// **One `, N <marker><names>` segment at byte `at` of `tail`**: its count, its names (up to the
/// next comma or the end) and the byte after them. `None` when `tail` holds no segment with this
/// marker there, so the next segment, or the end, is tried at the same byte.
///
/// A `, ` always opens a segment, so a count must follow it whichever list it opens, and the count
/// must be the number of names.
fn segment<'a>(
    tail: &'a str,
    at: usize,
    marker: &str,
) -> Result<Option<(usize, &'a str, usize)>, Error> {
    let bytes = tail.as_bytes();
    if !bytes[at..].starts_with(b", ") {
        return Ok(None);
    }
    let (count, after_count) = count(tail, at + 2)?;
    let start = word(tail, after_count, " ")?;
    if !bytes[start..].starts_with(marker.as_bytes()) {
        return Ok(None);
    }
    let start = start + marker.len();
    let end = bytes[start..]
        .iter()
        .position(|&b| b == b',')
        .map_or(bytes.len(), |length| start + length);
    if count_names(bytes, start, end)? != count {
        return Err(Error::new(ErrorKind::CountMismatch, at + 2));
    }
    Ok(Some((count, &tail[start..end], end)))
}

/// **How many names bytes `start..end` hold**, refused unless they are one or more check names
/// separated by single spaces. A check's name is `[a-z0-9_]`.
fn count_names(bytes: &[u8], start: usize, end: usize) -> Result<usize, Error> {
    let mut names = 0;
    let mut name_start = start;
    for (at, &b) in bytes.iter().enumerate().take(end).skip(start) {
        if b == b' ' {
            if at == name_start {
                return Err(Error::new(ErrorKind::EmptyName, at));
            }
            names += 1;
            name_start = at + 1;
        } else if !(b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') {
            return Err(Error::new(ErrorKind::UnexpectedByteInNames, at));
        }
    }
    if end == name_start {
        return Err(Error::new(ErrorKind::EmptyName, end));
    }
    Ok(names + 1)
}

/// **Why a verdict's tail is not the grammar, and where the reader stopped.**
///
/// [`ParsedVerdict::parse`] and [`ParsedVerdict::find_in`] return it. The name of this type is
/// provisional.
///
/// Name: provisional.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Error {
    kind: ErrorKind,
    offset: usize,
}

impl Error {
    const fn new(kind: ErrorKind, offset: usize) -> Self {
        Self { kind, offset }
    }

    /// The same refusal, counted from `at` bytes earlier.
    const fn after(self, at: usize) -> Self {
        Self::new(self.kind, at + self.offset)
    }

    /// What the reader found wrong.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// **The byte where the reader stopped**: in the tail for [`ParsedVerdict::parse`], in the
    /// line for [`ParsedVerdict::find_in`].
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn offset(&self) -> usize {
        self.offset
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at byte {}", self.kind, self.offset)
    }
}

impl core::error::Error for Error {}

/// **What a verdict's tail holds where the grammar does not allow it.** The name of this type and
/// of each variant is provisional.
///
/// Name: provisional.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    /// The tail does not open with `v` and a version.
    MissingVersion,
    /// A version other than [`VERSION`], which a later writer printed for a grammar this reader
    /// does not know.
    UnsupportedVersion {
        /// The version the line carries.
        found: usize,
    },
    /// No digit where the grammar has a count.
    MissingCount,
    /// A count of more than one digit that begins with `0`, which the writer never prints.
    LeadingZero,
    /// A count that does not fit a `usize`.
    CountTooLarge,
    /// The grammar's fixed words (` of `, ` passed`, the spaces after the version and a list's
    /// count) are not there.
    UnexpectedText,
    /// A name holds a byte that is not a lower-case ASCII letter, a digit or an underscore.
    UnexpectedByteInNames,
    /// A name list is empty, or its names are not separated by single spaces.
    EmptyName,
    /// A list's count differs from the number of names after it.
    CountMismatch,
    /// Text follows the last list, or the lists are out of order.
    TrailingText,
    /// Passed, absent and failed together exceed the total.
    CountsExceedTotal,
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedVersion { found } => {
                write!(f, "version {found}, which this reader does not read")
            }
            Self::MissingVersion => f.write_str("no version where the verdict has one"),
            Self::MissingCount => f.write_str("no count where the verdict has one"),
            Self::LeadingZero => f.write_str("a count with a leading zero"),
            Self::CountTooLarge => f.write_str("a count too large for a usize"),
            Self::UnexpectedText => f.write_str("text other than the verdict's fixed words"),
            Self::UnexpectedByteInNames => {
                f.write_str("a byte no check name holds, in a name list")
            }
            Self::EmptyName => f.write_str("an empty name in a name list"),
            Self::CountMismatch => {
                f.write_str("a count that differs from the names listed after it")
            }
            Self::TrailingText => f.write_str("text after the verdict's last list"),
            Self::CountsExceedTotal => f.write_str("more checks counted than the total"),
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::format;
    use std::vec::Vec;

    use super::*;

    const HEADS: Heads<'static> = Heads::new("example");
    const COUNT: usize = SELF_TEST_CHECK_COUNT;

    /// A tally with every check passed.
    fn all_passed() -> Tally {
        let mut t = Tally::new();
        for check in Check::all() {
            t.record(check, Outcome::Passed);
        }
        t
    }

    /// The line a green tally prints is the shape a console reader reads.
    #[test]
    fn a_tally_prints_the_verdict_the_console_reads() {
        let mut t = all_passed();
        t.record(check("block_device"), Outcome::Absent);
        t.record(check("userspace"), Outcome::Failed);
        assert_eq!(
            format!("{}", t.verdict(HEADS)),
            format!(
                "example self-test: v1 {} of {COUNT} passed, 1 absent: block_device, 1 FAILED: userspace",
                COUNT - 2
            )
        );
    }

    /// The checks walk the list in order, and each names its own entry.
    #[test]
    fn the_checks_are_the_list_in_order() {
        let names: Vec<_> = Check::all().map(Check::name).collect();
        assert_eq!(names, SELF_TEST_CHECKS);
        for (index, name) in SELF_TEST_CHECKS.iter().enumerate() {
            assert_eq!(check(name), Check { index });
        }
    }

    /// A check nobody recorded is named as a failure, so a half that never ran shows by name.
    #[test]
    fn an_unrecorded_check_fails_by_name() {
        let mut t = Tally::new();
        for check in Check::all().filter(|&c| c != check("teardown")) {
            t.record(check, Outcome::Passed);
        }
        let missing: Vec<_> = t.fail_unrecorded().collect();
        assert_eq!(missing, [check("teardown")]);
        assert!(format!("{}", t.verdict(HEADS)).ends_with("1 FAILED: teardown"));
    }

    /// The three words survive the hand-over, and a bit claimed twice keeps the worst outcome.
    #[test]
    fn the_words_round_trip_and_keep_the_worst() {
        let mut t = Tally::new();
        t.record(check("exceptions"), Outcome::Passed);
        t.record(check("device_interrupt"), Outcome::Absent);
        t.record(check("timer"), Outcome::Failed);
        assert_eq!(Tally::from_words(t.to_words()), t);
        let both = check("mapping").bit();
        let forged = Tally::from_words([both, both, 0]);
        assert_eq!(forged.to_words(), [0, both, 0]);
    }

    /// The packed word carries the same tally as the three words, and keeps the worst outcome.
    #[test]
    fn the_packed_word_round_trips_and_keeps_the_worst() {
        let mut t = all_passed();
        t.record(check("true_random_number_generator"), Outcome::Absent);
        t.record(check("frames"), Outcome::Failed);
        assert_eq!(Tally::from_packed(t.to_packed()), t);
        let both = check("mapping").bit();
        let forged = Tally::from_packed(both | (both << PACKED_FIELD_BITS));
        assert_eq!(forged.to_words(), [0, both, 0]);
        assert_eq!(
            Tally::from_packed(u64::MAX).to_words()[1].count_ones() as usize,
            COUNT
        );
    }

    /// A subject line reads back as the thread it names, and nothing else does.
    #[test]
    fn a_subject_line_names_its_thread() {
        let line = format!(
            "{}",
            SubjectLine::new(HEADS, 8_589_934_611, check("supervised"))
        );
        assert_eq!(
            line,
            "example self-test subject: thread 8589934611, which the supervised check kills on purpose"
        );
        assert_eq!(SubjectLine::thread_in(HEADS, &line), Some(8_589_934_611));
        assert_eq!(
            SubjectLine::thread_in(HEADS, "  user thread 19 killed: Data abort"),
            None
        );
        assert_eq!(
            SubjectLine::thread_in(HEADS, "example self-test subject: thread x"),
            None
        );
        assert!(
            !HEADS.self_test().is_in(&line),
            "a subject line is not a verdict line"
        );
    }

    /// A check has an outcome once it is recorded, whatever the outcome, and recording one check
    /// leaves every other check's outcome alone.
    #[test]
    fn recording_one_check_keeps_the_others() {
        let mut t = Tally::new();
        assert!(!t.is_recorded(check("timer")));
        t.record(check("timer"), Outcome::Passed);
        t.record(check("clock"), Outcome::Failed);
        t.record(check("block_device"), Outcome::Absent);
        t.record(check("true_random_number_generator"), Outcome::Absent);
        for name in [
            "timer",
            "clock",
            "block_device",
            "true_random_number_generator",
        ] {
            assert!(t.is_recorded(check(name)), "{name}");
        }
        assert!(!t.is_recorded(check("mapping")));
        assert_eq!(
            format!("{}", t.verdict(HEADS)),
            format!(
                "example self-test: v1 1 of {COUNT} passed, 2 absent: block_device true_random_number_generator, 1 FAILED: clock"
            )
        );
    }

    /// With every check recorded, nothing is failed for being unrecorded and the verdict is clean.
    #[test]
    fn a_full_tally_fails_nothing_unrecorded() {
        let mut t = all_passed();
        assert_eq!(t.fail_unrecorded().count(), 0);
        assert_eq!(
            format!("{}", t.verdict(HEADS)),
            format!("example self-test: v1 {COUNT} of {COUNT} passed")
        );
    }

    /// A failed or absent check is recorded, so only the checks with no outcome at all are failed
    /// for being unrecorded.
    #[test]
    fn failed_and_absent_checks_are_not_unrecorded() {
        let mut t = all_passed();
        t.record(check("clock"), Outcome::Failed);
        t.record(check("true_random_number_generator"), Outcome::Absent);
        assert_eq!(t.fail_unrecorded().count(), 0);
    }

    /// A name off the list stops at the list's end, with the message that names the list.
    #[test]
    #[should_panic(expected = "not a check in boot_ladder::SELF_TEST_CHECKS")]
    fn a_name_off_the_list_is_refused() {
        let _ = check("not_a_check");
    }

    /// **What the writer prints, the reader reads back**, for every combination of outcomes the
    /// tally can hold: the counts, and each name list in order. The test that fails when a
    /// separator changes on one side only.
    #[test]
    fn a_printed_verdict_parses_back_to_its_tally() {
        for (passed, absent, failed) in [
            (0usize, 0usize, 0usize),
            (COUNT, 0, 0),
            (COUNT - 2, 1, 1),
            (1, 3, 2),
            (0, 0, COUNT),
            (0, COUNT, 0),
        ] {
            let mut t = Tally::new();
            for check in Check::all() {
                let i = check.index;
                let outcome = if i < passed {
                    Outcome::Passed
                } else if i < passed + absent {
                    Outcome::Absent
                } else if i < passed + absent + failed {
                    Outcome::Failed
                } else {
                    continue;
                };
                t.record(check, outcome);
            }
            let line = format!("{}", t.verdict(HEADS));
            let read = ParsedVerdict::find_in(HEADS, &line)
                .expect("the printed verdict has its head")
                .expect("the printed verdict parses");
            let expected =
                |mask: u64| -> Vec<&'static str> { checks_in(mask).map(Check::name).collect() };
            assert_eq!(read.total(), COUNT, "{line}");
            assert_eq!(
                read.passed_count(),
                t.passed.count_ones() as usize,
                "{line}"
            );
            assert_eq!(
                read.absent_count(),
                t.absent.count_ones() as usize,
                "{line}"
            );
            assert_eq!(
                read.failed_count(),
                t.failed.count_ones() as usize,
                "{line}"
            );
            assert_eq!(read.absent_names().collect::<Vec<_>>(), expected(t.absent));
            assert_eq!(read.failed_names().collect::<Vec<_>>(), expected(t.failed));
            assert_eq!(read.is_red(), t.failed != 0);
            assert!(read.has_known_total());
        }
    }

    /// A number needs a digit: text with none yields nothing, and a number stops at its first
    /// non-digit. A count never begins with a zero unless it is zero.
    #[test]
    fn a_number_needs_a_digit_and_stops_at_a_non_digit() {
        assert_eq!(leading_number(b""), None);
        assert_eq!(leading_number(b"x1"), None);
        assert_eq!(leading_number(b"42, 7"), Some((42, 2)));
        assert_eq!(count("x", 0), Err(Error::new(ErrorKind::MissingCount, 0)));
        assert_eq!(count("a 5 passed", 2), Ok((5, 3)));
        assert_eq!(count("a 0 passed", 2), Ok((0, 3)));
        assert_eq!(count("a 10", 2), Ok((10, 4)));
        assert_eq!(
            count("a 05 passed", 2),
            Err(Error::new(ErrorKind::LeadingZero, 2))
        );
        assert_eq!(
            count("a 99999999999999999999999", 2),
            Err(Error::new(ErrorKind::CountTooLarge, 2))
        );
    }

    /// The reader finds the head after bytes a serial link corrupted, ignores trailing white
    /// space, and takes an older kernel's total as printed.
    #[test]
    fn the_reader_takes_what_a_log_holds() {
        let read = ParsedVerdict::find_in(
            HEADS,
            "\u{fffd}x example self-test: v1 4 of 5 passed, 1 absent: clock \r",
        )
        .expect("a verdict head after noise")
        .expect("a verdict after noise");
        assert_eq!((read.passed_count(), read.total()), (4, 5));
        assert_eq!(read.absent_names().collect::<Vec<_>>(), ["clock"]);
        assert_eq!(read.failed_names().count(), 0);
        assert!(!read.is_red());
        assert!(read.has_known_total());
    }

    /// Only the current list's length and the earlier lengths are totals a kernel counted
    /// against.
    #[test]
    fn only_a_listed_total_is_known() {
        let total = |text: &str| ParsedVerdict::parse(text).map(|v| v.has_known_total());
        assert_eq!(total(&format!("v1 0 of {COUNT} passed")), Ok(true));
        for &earlier in EARLIER_SELF_TEST_CHECK_COUNTS {
            assert_eq!(total(&format!("v1 0 of {earlier} passed")), Ok(true));
        }
        for unknown in [0, 1, 14, COUNT + 1] {
            assert_eq!(
                total(&format!("v1 0 of {unknown} passed")),
                Ok(false),
                "{unknown}"
            );
        }
    }

    /// **Every tail the writer cannot print is refused**, with the cause and the byte where the
    /// reader stopped: no version or another one, a different separator, a wrong order, a bad or
    /// empty name, a count that disagrees with its names or with the total, text after the lists,
    /// a count that does not fit.
    #[test]
    fn a_tail_the_writer_cannot_print_is_refused() {
        use ErrorKind::*;
        for (tail, kind, offset) in [
            ("", MissingVersion, 0),
            ("3 of 4 passed", MissingVersion, 0),
            ("v 3 of 4 passed", MissingCount, 1),
            ("v2 3 of 4 passed", UnsupportedVersion { found: 2 }, 1),
            ("v0 3 of 4 passed", UnsupportedVersion { found: 0 }, 1),
            ("v01 3 of 4 passed", LeadingZero, 1),
            ("v1, 3 of 4 passed", UnexpectedText, 2),
            ("v1 ", UnexpectedText, 2),
            ("v1 x", MissingCount, 3),
            ("v1 3 of three passed", MissingCount, 8),
            ("v1 3 off 4 passed", UnexpectedText, 4),
            ("v1 3 of 4 pass", UnexpectedText, 9),
            ("v1 3 of 04 passed", LeadingZero, 8),
            ("v1 3 of 4 passed,", TrailingText, 16),
            (
                "v1 2 of 4 passed, 1 FAILED: clock, 1 absent: timer",
                TrailingText,
                33,
            ),
            (
                "v1 2 of 4 passed, 1 absent: clock; 1 FAILED: timer",
                UnexpectedByteInNames,
                33,
            ),
            (
                "v1 3 of 4 passed, 1 FAILED: Clock",
                UnexpectedByteInNames,
                28,
            ),
            ("v1 3 of 4 passed, one absent: clock", MissingCount, 18),
            ("v1 3 of 4 passed, 1absent: clock", UnexpectedText, 19),
            ("v1 3 of 4 passed, 1 skipped: clock", TrailingText, 16),
            ("v1 3 of 4 passed and more", TrailingText, 16),
            ("v1 3 of 4 passed, 0 absent: , 1 FAILED: a", EmptyName, 28),
            ("v1 2 of 4 passed, 2 absent: a  b", EmptyName, 30),
            ("v1 2 of 4 passed, 2 absent:  a b", EmptyName, 28),
            ("v1 2 of 4 passed, 1 absent: a , 1 FAILED: b", EmptyName, 30),
            ("v1 1 of 2 passed, 5 FAILED: a", CountMismatch, 18),
            ("v1 0 of 2 passed, 1 FAILED: a b", CountMismatch, 18),
            ("v1 99 of 3 passed", CountsExceedTotal, 9),
            (
                "v1 2 of 3 passed, 1 absent: a, 1 FAILED: b",
                CountsExceedTotal,
                8,
            ),
            (
                "v1 0 of 1 passed, 1 absent: a, 1 FAILED: b",
                CountsExceedTotal,
                8,
            ),
            ("v1 99999999999999999999999 of 4 passed", CountTooLarge, 3),
        ] {
            let refusal = ParsedVerdict::parse(tail).expect_err(tail);
            assert_eq!(
                (refusal.kind(), refusal.offset()),
                (kind, offset),
                "{tail:?}"
            );
        }
    }

    /// The counts may add up to less than the total, which a tally that never failed its
    /// unrecorded checks prints, and up to the total exactly.
    #[test]
    fn counts_below_or_at_the_total_are_read() {
        for tail in [
            "v1 0 of 3 passed",
            "v1 1 of 3 passed, 1 absent: a, 1 FAILED: b",
            "v1 0 of 2 passed, 2 FAILED: a b",
            "v1 0 of 1 passed, 1 absent: a",
        ] {
            assert!(ParsedVerdict::parse(tail).is_ok(), "{tail:?}");
        }
        let sum_overflows = format!("v1 {} of {} passed, 1 absent: a", usize::MAX, usize::MAX);
        assert_eq!(
            ParsedVerdict::parse(&sum_overflows).map_err(|e| e.kind()),
            Err(ErrorKind::CountsExceedTotal)
        );
        let failed_overflows = format!("v1 {} of {} passed, 1 FAILED: a", usize::MAX, usize::MAX);
        assert_eq!(
            ParsedVerdict::parse(&failed_overflows).map_err(|e| e.kind()),
            Err(ErrorKind::CountsExceedTotal)
        );
    }

    /// A line with no verdict head holds no verdict; a line with the head and a damaged tail is a
    /// refusal counted from the start of the line.
    #[test]
    fn no_head_is_none_and_a_damaged_tail_is_a_refusal() {
        assert_eq!(
            ParsedVerdict::find_in(HEADS, "example self-test subject: thread 4"),
            None
        );
        assert_eq!(ParsedVerdict::find_in(HEADS, "nothing here"), None);
        let refusal = ParsedVerdict::find_in(HEADS, "  example self-test: v1 3 of 4 passed!")
            .expect("the line has the head")
            .expect_err("the tail is damaged");
        assert_eq!(refusal.kind(), ErrorKind::TrailingText);
        assert_eq!(refusal.offset(), 37);
        let older = ParsedVerdict::find_in(HEADS, "example self-test: 5 of 5 passed")
            .expect("the line has the head")
            .expect_err("a line without a version is refused");
        assert_eq!(
            (older.kind(), older.offset()),
            (ErrorKind::MissingVersion, 19)
        );
    }

    /// A refusal prints its cause and its byte, in lower case and with no closing period.
    #[test]
    fn a_refusal_says_what_and_where() {
        use ErrorKind::*;
        let printed = [
            MissingVersion,
            UnsupportedVersion { found: 2 },
            MissingCount,
            LeadingZero,
            CountTooLarge,
            UnexpectedText,
            UnexpectedByteInNames,
            EmptyName,
            CountMismatch,
            TrailingText,
            CountsExceedTotal,
        ]
        .map(|kind| format!("{}", Error::new(kind, 7)));
        assert_eq!(
            printed,
            [
                "no version where the verdict has one at byte 7",
                "version 2, which this reader does not read at byte 7",
                "no count where the verdict has one at byte 7",
                "a count with a leading zero at byte 7",
                "a count too large for a usize at byte 7",
                "text other than the verdict's fixed words at byte 7",
                "a byte no check name holds, in a name list at byte 7",
                "an empty name in a name list at byte 7",
                "a count that differs from the names listed after it at byte 7",
                "text after the verdict's last list at byte 7",
                "more checks counted than the total at byte 7",
            ]
        );
        let refusal: &dyn core::error::Error = &Error::new(TrailingText, 0);
        assert!(refusal.source().is_none());
    }

    /// Each outcome prints its word in the same column, the widths the kernel always printed.
    #[test]
    fn every_outcome_keeps_the_check_line_columns() {
        for (outcome, printed) in [
            (
                Outcome::Passed,
                "  self-test       : clock      ok      read 3 s",
            ),
            (
                Outcome::Failed,
                "  self-test       : clock      FAILED  read 3 s",
            ),
            (
                Outcome::Absent,
                "  self-test       : clock      absent  read 3 s",
            ),
        ] {
            let line = CheckLine::new(check("clock"), outcome, format_args!("read 3 s"));
            assert_eq!(format!("{line}"), printed);
        }
    }
}

/// Proofs, run by `cargo kani` and compiled by nothing else.
#[cfg(kani)]
mod verification {
    use super::*;

    /// Falsification: replayable `crates/boot_ladder/falsifications/verdict.verification.a_count_is_read_without_overflow.patch`
    /// **Reading a count never overflows, however many digits arrive.** Twenty digits overflow a
    /// 64-bit count, so the bound is one digit longer than that. Other bytes end the count at the
    /// first one, which the segment harness below covers.
    ///
    #[kani::proof]
    #[kani::unwind(23)]
    fn a_count_is_read_without_overflow() {
        const LEN_BYTES: usize = 21;
        let bytes: [u8; LEN_BYTES] = kani::any();
        let len: usize = kani::any();
        kani::assume(len <= LEN_BYTES);
        if let Some((_, end)) = leading_number(&bytes[..len]) {
            assert!(end <= len);
        }
    }

    /// Falsification: replayable `crates/boot_ladder/falsifications/verdict.verification.a_segment_is_read_without_panicking.patch`
    /// **Reading one list segment never panics and returns only plain names**, whatever bytes
    /// follow its marker, so a name list holds nothing a reader could mistake for the grammar. The
    /// marker is one byte, so the bound leaves room for names after it.
    ///
    #[kani::proof]
    #[kani::unwind(14)]
    fn a_segment_is_read_without_panicking() {
        const LEN_BYTES: usize = 12;
        let bytes: [u8; LEN_BYTES] = kani::any();
        let len: usize = kani::any();
        kani::assume(len <= LEN_BYTES);
        let mut i = 0;
        while i < LEN_BYTES {
            kani::assume(bytes[i].is_ascii());
            i += 1;
        }
        let text = core::str::from_utf8(&bytes[..len]).unwrap();
        if let Ok(Some((_, names, end))) = segment(text, 0, "x") {
            assert!(names.len() <= end && end <= text.len());
            assert!(
                names.bytes().all(|b| b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || b == b'_'
                    || b == b' ')
            );
        }
    }
}
