//! **Expansion: what a pattern on the command line designates.**
//!
//! The `byte_glob` crate answers whether a pattern matches a name; this module turns that into an
//! authority. The expansion you see is the grant: `echo *.txt` prints the authority `rm *.txt`
//! would transfer, because both drive one [`Expander`] over the same listing. [`Name`] and
//! [`NameSet`] own their bytes, since a matched name comes out of a listing read into a reused
//! buffer, not out of the line. Only a token's last component expands; `**` and qualifiers are
//! out.
//!
//! Name: ratified 2026-11-20 (UTC).

use crate::Error;
use crate::navigation::{self, Step};

/// The longest name a grant can carry, which is [`crate::MAXIMUM_FILE_NAME_BYTES`], as is
/// [`navigation::MAXIMUM_NAME_BYTES`]: one limit, named here for the module that reads it.
///
/// Name: ratified 2026-11-20 (UTC).
pub const MAXIMUM_NAME_BYTES: usize = crate::MAXIMUM_FILE_NAME_BYTES;

/// **The most names one expansion may grant**: Unix's `ARG_MAX` as a capability limit. The set
/// travels by value in a frame the caretaker keeps whole and through four frames of the shell's
/// stack, and sixteen run a small stack out. It matches
/// `caretaker_start_conventions::nameset::MAXIMUM_NAMES`, and a caller that links both pins the two together
/// in its own tests. Exceeding it is
/// [`Error::TooManyNames`] at the prompt, never a truncation.
///
/// Name: ratified 2026-10-27 (#2797).
pub const MAXIMUM_NAMES: usize = 8;

/// **The most bytes of name one expansion may grant, all its names together**, for
/// [`MAXIMUM_NAMES`]'s reason: a [`NameSet`] is copied through the shell's deepest frames, so it
/// holds its names packed in this many bytes rather than [`MAXIMUM_NAMES`] slots of
/// [`MAXIMUM_NAME_BYTES`] each. It matches `caretaker_start_conventions::nameset::MAXIMUM_NAME_SET_BYTES`, pinned the same way,
/// and exceeding it is the same [`Error::TooManyNames`].
///
/// Name: ratified 2026-11-20 (UTC).
pub const MAXIMUM_NAME_SET_BYTES: usize = 512;

// `NameSet::ends` holds offsets into the packed bytes as `u16`, and `Name` holds its length as a `u8`.
const _: () = assert!(MAXIMUM_NAME_SET_BYTES <= u16::MAX as usize);
const _: () = assert!(MAXIMUM_NAME_BYTES <= u8::MAX as usize);

/// One name, owned. See the module note: a name a pattern produced is not a slice of the line.
///
/// Name: provisional.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Name {
    bytes: [u8; MAXIMUM_NAME_BYTES],
    length_bytes: u8,
}

/// Written as the name it holds, because a `Debug` full of zero padding is one nobody reads, and
/// [`crate::Endowment`] carries these into every failing assertion.
impl core::fmt::Debug for Name {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match core::str::from_utf8(self.as_bytes()) {
            Ok(s) => write!(f, "{s:?}"),
            Err(_) => write!(f, "{:?}", self.as_bytes()),
        }
    }
}

impl Name {
    /// A name, or `None` if it cannot travel in a grant at all. **`None` rather than a truncation**,
    /// for [`crate::is_valid_file_name`]'s reason: a truncated filename is a different file, and this is
    /// the path that decides what gets granted.
    ///
    /// Name: provisional.
    pub fn new(name: &[u8]) -> Option<Name> {
        if !crate::is_valid_file_name(name) {
            return None;
        }
        let mut bytes = [0u8; MAXIMUM_NAME_BYTES];
        bytes[..name.len()].copy_from_slice(name);
        Some(Name {
            bytes,
            length_bytes: name.len() as u8,
        })
    }

    /// The name's bytes, without padding.
    ///
    /// Name: provisional.
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.length_bytes as usize]
    }
}

/// **Why a set did not take a name**: the name cannot travel in a grant, the set already holds
/// it, or the set is full by count or by bytes. The caller turns it into the refusal that suits the
/// line. The variant names are provisional.
///
/// Name: provisional (`NameSetFull` until the release review renamed it under the errors decision).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum NameSetError {
    /// The name cannot travel in a grant ([`crate::is_valid_file_name`]).
    NotAName,
    /// The set holds the name already.
    AlreadyHeld,
    /// The set holds [`MAXIMUM_NAMES`] names already.
    TooManyNames,
    /// The name would take the set past [`MAXIMUM_NAME_SET_BYTES`].
    TooManyBytes,
}

impl NameSetError {
    /// The line the shell prints for this cause.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn message(self) -> &'static str {
        match self {
            NameSetError::NotAName => {
                "a name it matched cannot travel in a grant: at most 252 bytes"
            }
            NameSetError::AlreadyHeld => "that name is in the set already",
            NameSetError::TooManyNames => "that matches more names than one grant carries",
            NameSetError::TooManyBytes => {
                "the names it matched are longer together than one grant carries"
            }
        }
    }
}

/// Prints [`NameSetError::message`].
impl core::fmt::Display for NameSetError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.message())
    }
}

impl core::error::Error for NameSetError {}

/// **The namespace a grant designates**: one name for a plain token, the matched names for a
/// pattern.
///
/// This is the type that makes a pattern's grant true in the code rather than only in the prose.
/// A file caretaker serves "a namespace of exactly one name"; globbing generalizes it to
/// a set, and a literal operand is simply the set of one. Same caretaker shape, same `moho_abi::file_system`
/// protocol above and below, wider namespace, nothing new in the kernel.
///
/// Each name carries what the directory said it was, because the caretaker answers `READDIR` from
/// the set itself (`caretaker_start_conventions::nameset`), and because a listing is a rendering of authority.
///
/// Name: provisional.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct NameSet {
    /// The names, packed end to end in order: name `i` is `bytes[start(i)..ends[i]]`. Packed rather
    /// than [`MAXIMUM_NAMES`] slots of [`MAXIMUM_NAME_BYTES`], because this is copied by value through
    /// the shell's deepest frames ([`MAXIMUM_NAME_SET_BYTES`]).
    bytes: [u8; MAXIMUM_NAME_SET_BYTES],
    /// Where each name ends in `bytes`, in step with `is_directory`.
    ends: [u16; MAXIMUM_NAMES],
    /// Whether each name is a directory, in step with `ends`.
    ///
    /// Name: ratified 2026-10-18 (calef), for this field and for the `is_directory` parameters
    /// that feed it.
    is_directory: [bool; MAXIMUM_NAMES],
    n: usize,
}

/// A name's bytes shown as [`Name`] shows them: as text when they are UTF-8, as bytes otherwise.
struct NameText<'a>(&'a [u8]);

impl core::fmt::Debug for NameText<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match core::str::from_utf8(self.0) {
            Ok(s) => write!(f, "{s:?}"),
            Err(_) => write!(f, "{:?}", self.0),
        }
    }
}

impl core::fmt::Debug for NameSet {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_list()
            .entries(self.iter().map(|(name, _)| NameText(name)))
            .finish()
    }
}

impl Default for NameSet {
    fn default() -> Self {
        NameSet::empty()
    }
}

impl NameSet {
    /// A set holding no names.
    ///
    /// Name: provisional.
    pub const fn empty() -> Self {
        NameSet {
            bytes: [0; MAXIMUM_NAME_SET_BYTES],
            ends: [0; MAXIMUM_NAMES],
            is_directory: [false; MAXIMUM_NAMES],
            n: 0,
        }
    }

    /// The set of exactly one name: what a token with no pattern in it designates.
    ///
    /// Name: provisional.
    pub fn one(name: &[u8], is_directory: bool) -> Option<NameSet> {
        let mut set = NameSet::empty();
        set.try_push(name, is_directory).ok().map(|()| set)
    }

    /// Where name `i` starts in `bytes`.
    fn start(&self, i: usize) -> usize {
        if i == 0 { 0 } else { self.ends[i - 1] as usize }
    }

    /// Name `i`.
    fn name(&self, i: usize) -> &[u8] {
        &self.bytes[self.start(i)..self.ends[i] as usize]
    }

    /// The bytes of name the set holds, all its names together.
    ///
    /// Name: ratified 2026-11-20 (UTC).
    pub fn total_name_size_bytes(&self) -> usize {
        self.start(self.n)
    }

    /// Whether `len` more bytes of name fit beside what is held.
    fn has_room_for(&self, len: usize) -> bool {
        self.n < MAXIMUM_NAMES && self.total_name_size_bytes() + len <= MAXIMUM_NAME_SET_BYTES
    }

    /// Add a name. A [`NameSetError`] cause if the set is full, by count or by bytes, or the name
    /// cannot travel in a grant or is already held; the caller must turn that into a refusal rather than
    /// carrying on with a smaller set.
    ///
    /// # Errors
    ///
    /// [`NameSetError::NotAName`] when the name is not a file name ([`crate::is_valid_file_name`]),
    /// then [`NameSetError::AlreadyHeld`] when it is held already, [`NameSetError::TooManyNames`]
    /// when the set holds [`MAXIMUM_NAMES`] names already, and [`NameSetError::TooManyBytes`] when
    /// the name would take it past [`MAXIMUM_NAME_SET_BYTES`]. The set stays as it was.
    ///
    /// Name: ratified 2026-11-20 (UTC). `try_` because it can fail, and it returns a `Result`
    /// rather than a `bool`.
    pub fn try_push(&mut self, name: &[u8], is_directory: bool) -> Result<(), NameSetError> {
        if !crate::is_valid_file_name(name) {
            return Err(NameSetError::NotAName);
        }
        if self.contains(name) {
            return Err(NameSetError::AlreadyHeld);
        }
        if !self.has_room_for(name.len()) {
            return Err(if self.n == MAXIMUM_NAMES {
                NameSetError::TooManyNames
            } else {
                NameSetError::TooManyBytes
            });
        }
        self.insert(self.n, name, is_directory);
        Ok(())
    }

    /// Put `name` at index `at`, moving the names from `at` on up by one. The caller has checked
    /// [`NameSet::has_room_for`].
    fn insert(&mut self, at: usize, name: &[u8], is_directory: bool) {
        let from = self.start(at);
        let used = self.total_name_size_bytes();
        let len = name.len();
        self.bytes.copy_within(from..used, from + len);
        self.bytes[from..from + len].copy_from_slice(name);
        for end in &mut self.ends[at..self.n] {
            *end += len as u16;
        }
        self.ends.copy_within(at..self.n, at + 1);
        self.is_directory.copy_within(at..self.n, at + 1);
        self.ends[at] = (from + len) as u16;
        self.is_directory[at] = is_directory;
        self.n += 1;
    }

    /// How many names the set holds.
    ///
    /// Name: provisional.
    pub fn len(&self) -> usize {
        self.n
    }

    /// Whether the set holds no names.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    /// Whether the set holds exactly `name`.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn contains(&self, name: &[u8]) -> bool {
        self.iter().any(|(n, _)| n == name)
    }

    /// **Keep the smallest names offered that fit**, in ascending byte order, which is how one
    /// [`Batch`] is selected out of a match too large to hand over at once.
    ///
    /// Returns whether nothing was left out: `false` when `name` itself, or names it displaced, did
    /// not fit. The name goes in when it sorts below a name held, displacing the largest ones until
    /// the set fits [`MAXIMUM_NAMES`] and [`MAXIMUM_NAME_SET_BYTES`] again, so what is left out always sorts
    /// after what is kept. The caller then refuses every later name after the set's last
    /// ([`Expander::offer`]), or a short name could slip in behind a long one that was left out and
    /// the next batch would skip it. It takes a name the caller has established can travel in a
    /// grant.
    fn keep_smallest(&mut self, name: &[u8], is_directory: bool) -> bool {
        // Where it belongs: the first slot holding a name that sorts after it.
        let at = (0..self.n).find(|&i| self.name(i) > name).unwrap_or(self.n);
        let mut kept_all = true;
        // Bounded by how many names sort after it, not by the room check alone, so the walk
        // always ends.
        for _ in at..self.n {
            if self.has_room_for(name.len()) {
                break;
            }
            self.drop_last();
            kept_all = false;
        }
        if !self.has_room_for(name.len()) {
            // Everything after it is gone and it still does not fit: it belongs to a later batch.
            return false;
        }
        self.insert(at, name, is_directory);
        kept_all
    }

    /// Drop the last name, zeroing its bytes and its slots, so two sets holding the same names
    /// compare equal however they were built.
    fn drop_last(&mut self) {
        let last = self.n - 1;
        let start = self.start(last);
        self.bytes[start..self.ends[last] as usize].fill(0);
        self.ends[last] = 0;
        self.is_directory[last] = false;
        self.n = last;
    }

    /// The **last** name in the set, which is a batch's watermark: the exclusive lower bound the
    /// next batch resumes from. `None` for an empty set, which is a sweep that is over.
    ///
    /// Name: provisional.
    pub fn last(&self) -> Option<&[u8]> {
        (self.n > 0).then(|| self.name(self.n - 1))
    }

    /// `(name, is_directory)` per name, in the order the directory yielded them, or in **byte order** for
    /// a set [`BatchExpander`] selected.
    ///
    /// The two differ because a batch's last name is its successor's boundary, so batching needs a
    /// total order and one expansion needs none. Sorting the unbatched case too would be a change to
    /// what `echo *.txt` prints, bought for nothing.
    ///
    /// Name: provisional.
    pub fn iter(&self) -> impl Iterator<Item = (&[u8], bool)> {
        (0..self.n).map(|i| (self.name(i), self.is_directory[i]))
    }

    /// The one name, when the set holds exactly one. A grant that must designate a single thing (a
    /// per-file grant) asks this and refuses when the answer is `None`.
    ///
    /// Name: provisional.
    pub fn only(&self) -> Option<&[u8]> {
        (self.n == 1).then(|| self.name(0))
    }
}

/// **The one expander both `echo` and the grant planner drive.**
///
/// The caller enumerates a directory (which needs `ENUMERATE` on it, and nothing more) and offers
/// every entry; this decides membership and refuses at the two edges. Keeping it a fed collector
/// rather than a function over a slice is what lets the shell read a directory in rounds out of one
/// reused page without ever holding the whole listing.
///
/// # Examples
///
/// ```
/// use grant_plan::expansion::Expander;
///
/// let mut expander = Expander::new(b"*.txt");
/// for (name, is_directory) in [(&b"a.txt"[..], false), (b"notes", true), (b"b.txt", false)] {
///     expander.offer(name, is_directory);
/// }
/// let names = expander.finish()?;
/// assert!(names.iter().map(|(name, _)| name).eq([&b"a.txt"[..], b"b.txt"]));
/// # Ok::<(), grant_plan::Error>(())
/// ```
///
/// Name: provisional.
#[derive(Debug)]
pub struct Expander<'a> {
    collector: Collector<'a>,
}

/// **One batch of an expansion too large to hand over at once**, resumed from a name.
///
/// The same membership decision as [`Expander`] and a different collection policy: instead of
/// refusing the ninth match, this takes the smallest matches strictly after its [`Resume`] that fit
/// [`MAXIMUM_NAMES`] and [`MAXIMUM_NAME_SET_BYTES`], and reports that the rest exist. Membership is
/// decided once, in one private step both types share, so a batched line and an unbatched one
/// cannot disagree about what a pattern designates. Each type has the one `finish` that suits it,
/// so the compiler refuses the wrong pairing. The name is provisional.
///
/// # Examples
///
/// ```
/// use grant_plan::expansion::{BatchExpander, Resume};
///
/// let mut first = BatchExpander::new(b"*", Resume::Start);
/// for name in [&b"c"[..], b"a", b"b"] {
///     first.offer(name, false);
/// }
/// let batch = first.finish()?;
/// assert!(batch.names.iter().map(|(name, _)| name).eq([&b"a"[..], b"b", b"c"]));
/// assert_eq!(batch.next_resume(), None);
/// # Ok::<(), grant_plan::Error>(())
/// ```
///
/// A batch finishes as a [`Batch`], never as a whole set:
///
/// ```compile_fail
/// use grant_plan::expansion::{BatchExpander, NameSet, Resume};
///
/// let names: Result<NameSet, _> = BatchExpander::new(b"*", Resume::Start).finish();
/// ```
///
/// Name: provisional.
#[derive(Debug)]
pub struct BatchExpander<'a> {
    collector: Collector<'a>,
    /// Where this batch resumes from.
    resume: Resume,
    /// A match beyond this batch was seen, which in a batch is a fact to report rather than a
    /// refusal. Once it is, a match after the set's last name is left out too, so the batch stays
    /// a prefix of the ordering ([`NameSet::keep_smallest`]).
    more: bool,
}

/// The membership decision both expanders share, and what they collected.
#[derive(Debug)]
struct Collector<'a> {
    pattern: &'a [u8],
    set: NameSet,
    /// A matched name the set could not take. Kept as a refusal rather than dropped, because the
    /// two ways it happens are the two ways a grant could silently become a prefix of what the
    /// command matched.
    refused: Option<Error>,
}

impl<'a> Collector<'a> {
    const fn new(pattern: &'a [u8]) -> Self {
        Collector {
            pattern,
            set: NameSet::empty(),
            refused: None,
        }
    }

    /// Whether `name` is a new match the set may take. A match that cannot travel in a grant is
    /// refused here, before either collection policy: a batch may not drop it either, which would
    /// be the silent prefix this exists to refuse.
    fn admits(&mut self, name: &[u8]) -> bool {
        if !byte_glob::matches(self.pattern, name) || self.set.contains(name) {
            return false;
        }
        if !crate::is_valid_file_name(name) {
            self.refused.get_or_insert(Error::MatchNotNameable);
            return false;
        }
        true
    }
}

/// **Where a batch starts**: at the beginning, or immediately after the last name of the batch
/// before it.
///
/// The resume point is a **name**, not a directory cursor, which `rm` taking names away would
/// shift. A name is stable under removal and insertion, so "the smallest matches strictly greater
/// than this" terminates whatever the command does to what it was handed, and a caller with a
/// small fixed heap never materializes a whole match.
///
/// [`Resume::After`] holds a whole [`Name`], up to 252 bytes, and a `Box` is not an option in a
/// crate with no allocator; there is one of these per sweep.
///
/// Name: provisional.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum Resume {
    #[default]
    /// Begin from the first name in byte order.
    Start,
    /// Resume after this name, which the previous batch ended on.
    After(Name),
}

/// **One batch of a match too large to hand over at once**: the names this invocation designates,
/// and whether the pattern still matches something beyond them.
///
/// `more` is what makes a sweep terminate without anyone counting: the shell asks for a batch, runs
/// it, and asks again from [`NameSet::last`] until a batch says there is nothing after it. Nobody
/// ever holds the whole match, which is the point rather than an accident of the implementation.
///
/// Name: provisional.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
#[non_exhaustive]
pub struct Batch {
    /// The names of this batch, in byte order.
    pub names: NameSet,
    /// Whether more names follow this batch.
    pub more: bool,
}

impl<'a> Expander<'a> {
    /// Expand `pattern`, which is one component: it is matched against a name, never against a path.
    ///
    /// Name: provisional.
    pub const fn new(pattern: &'a [u8]) -> Self {
        Expander {
            collector: Collector::new(pattern),
        }
    }

    /// Offer one directory entry.
    ///
    /// The dot rule is `byte_glob`'s default (`LeadingDot::Special`), so `*` does not match `.config`, and that
    /// default is not a compatibility habit here: `rm *` hands a child authority over everything it
    /// matched, so the default reading is the one that **grants less**. A user who wants the
    /// dotfiles asks for them and takes the larger grant deliberately.
    ///
    /// `byte_glob` treats `.` and `..` as ordinary names, so `.*` matches both. No listing this
    /// expander sees carries either: the file servers behind it store neither entry and refuse
    /// both names. A server whose listing did carry them would not widen a grant to a parent,
    /// because neither is a valid file name, and the line refuses with
    /// [`Error::MatchNotNameable`]. That refusal is how such a server shows up here.
    ///
    /// Name: provisional.
    pub fn offer(&mut self, name: &[u8], is_directory: bool) {
        let c = &mut self.collector;
        if c.admits(name) && c.set.try_push(name, is_directory).is_err() {
            c.refused.get_or_insert(Error::TooManyNames);
        }
    }

    /// The set, or the refusal to print.
    ///
    /// **A pattern that matched nothing is a refusal**, zsh's default rather than bash's. Nothing
    /// refuses `*` in a name, so passing the pattern through would build a grant for a name nobody
    /// has, which a later file called `*.rs` would make live; and an empty expansion is an empty
    /// grant.
    ///
    /// # Errors
    ///
    /// [`Error::NoMatch`] when nothing matched, and the refusal of a match the set could not take:
    /// [`Error::TooManyNames`] or [`Error::MatchNotNameable`].
    ///
    /// Name: provisional.
    pub fn finish(self) -> Result<NameSet, Error> {
        let c = self.collector;
        if let Some(r) = c.refused {
            return Err(r);
        }
        if c.set.is_empty() {
            return Err(Error::NoMatch);
        }
        Ok(c.set)
    }
}

impl<'a> BatchExpander<'a> {
    /// One batch of `pattern`'s matches, the smallest strictly after `resume`.
    ///
    /// Name: provisional.
    pub const fn new(pattern: &'a [u8], resume: Resume) -> Self {
        BatchExpander {
            collector: Collector::new(pattern),
            resume,
            more: false,
        }
    }

    /// Offer one directory entry, under the same membership rule as [`Expander::offer`].
    ///
    /// Name: provisional.
    pub fn offer(&mut self, name: &[u8], is_directory: bool) {
        if !self.collector.admits(name) {
            return;
        }
        // A batch takes what is strictly after its watermark, so a name an earlier batch already
        // designated is not offered to this one however the directory has been rearranged since.
        if let Resume::After(w) = self.resume
            && name <= w.as_bytes()
        {
            return;
        }
        let set = &mut self.collector.set;
        // Once a match was left out, everything this batch has left out sorts after its last name,
        // and so must every later match it leaves out, or the next batch, which resumes after that
        // last name, would skip one. A match below the last name may still displace it.
        if self.more && set.last().is_some_and(|last| name > last) {
            return;
        }
        if !set.keep_smallest(name, is_directory) {
            self.more = true;
        }
    }

    /// The batch, or the refusal to print.
    ///
    /// **An empty batch is not [`Error::NoMatch`] when it is a continuation.** The first batch of
    /// a sweep answers for the whole pattern, so a pattern matching nothing is refused there exactly
    /// as an unbatched one is; a later batch coming back empty means the sweep is over, which is a
    /// normal ending rather than a line that designated nothing. Getting this backwards would print
    /// "no name here matches that pattern" at the *end* of a successful sweep.
    ///
    /// # Errors
    ///
    /// [`Error::NoMatch`] when the first batch of a sweep is empty, and
    /// [`Error::MatchNotNameable`] for a match that cannot travel in a grant.
    ///
    /// Name: provisional.
    pub fn finish(self) -> Result<Batch, Error> {
        let c = self.collector;
        if let Some(r) = c.refused {
            return Err(r);
        }
        if c.set.is_empty() && self.resume == Resume::Start {
            return Err(Error::NoMatch);
        }
        Ok(Batch {
            names: c.set,
            more: self.more,
        })
    }
}

impl Batch {
    /// Where the batch after this one resumes, or `None` when this was the last.
    ///
    /// Both halves matter: a batch with nothing after it ends the sweep, and so does an empty batch,
    /// because there is no watermark to carry forward.
    ///
    /// Name: ratified 2026-11-20 (UTC).
    pub fn next_resume(&self) -> Option<Resume> {
        if !self.more {
            return None;
        }
        let last = self.names.last()?;
        Name::new(last).map(Resume::After)
    }
}

/// **Whether a token's last component is a pattern**, refusing one anywhere earlier.
///
/// `logs/*.txt` is a pattern over the names in `logs`; `*/report.txt` is not something this system
/// can answer, and the reason is not a limitation of the matcher:
/// descending into a directory means **holding a capability for it**, so a pattern that selects
/// directories to walk is asking an authority question, and hiding one inside a string matcher would
/// let a pattern walk into directories no one granted.
///
/// A token ending in `..` designates a directory rather than a name, so there is no pattern in it.
///
/// # Errors
///
/// [`Error::PatternInPath`] for a pattern in any component but the last, and the refusal
/// [`navigation::Path::parse`] answers for a token that is not a path, as the planner prints it.
///
/// Name: ratified 2026-11-20 (UTC).
pub fn last_component_has_magic(token: &[u8]) -> Result<bool, Error> {
    let parsed = navigation::Path::parse(token).map_err(crate::nav_refusal)?;
    let steps = parsed.steps();
    let Some((last, lead)) = steps.split_last() else {
        return Ok(false);
    };
    for step in lead {
        if let Step::Down(name) = step
            && byte_glob::has_magic(name)
        {
            return Err(Error::PatternInPath);
        }
    }
    Ok(match last {
        Step::Down(name) => byte_glob::has_magic(name),
        Step::Up => false,
    })
}

/// **Which of a line's words name something here, for a program that hears words.** The shell
/// builds it before it plans, as it builds an [`Expansion`], because only the shell can ask the
/// directory; the planner turns it into one [`crate::DirectoryGrant`] at the current directory.
///
/// **Names**: each word whose first component names an entry here, and for a program that may
/// create ([`crate::WordGrant::Create`]) each word that names nothing yet. **Here**: a word that is
/// `.`: to search here you type `rg pattern .`. Neither:
/// the line designated nothing and grants nothing.
///
/// Name: ratified 2026-11-20 (UTC).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct Designation {
    names: NameSet,
    here: bool,
}

impl Designation {
    /// Nothing designated.
    ///
    /// Name: provisional.
    pub const fn none() -> Self {
        Designation {
            names: NameSet::empty(),
            here: false,
        }
    }

    /// Add a name found here, or one the program may create. A full set is
    /// [`Error::TooManyNames`], and a name that cannot travel in a grant
    /// [`Error::MatchNotNameable`], rather than a smaller grant than the line said.
    ///
    /// # Errors
    ///
    /// [`Error::MatchNotNameable`] for a name that cannot travel in a grant, and
    /// [`Error::TooManyNames`] when the set is full. The designation stays as it was.
    ///
    /// Name: ratified 2026-11-20 (UTC).
    pub fn try_add_name(&mut self, name: &[u8], is_directory: bool) -> Result<(), Error> {
        if self.names.contains(name) {
            return Ok(());
        }
        if Name::new(name).is_none() {
            return Err(Error::MatchNotNameable);
        }
        if self.names.try_push(name, is_directory).is_ok() {
            Ok(())
        } else {
            Err(Error::TooManyNames)
        }
    }

    /// A word named the current directory itself.
    ///
    /// Name: ratified 2026-11-20 (UTC).
    pub fn designate_here(&mut self) {
        self.here = true;
    }

    /// The names designated, if the directory itself was not.
    ///
    /// Name: provisional.
    pub fn names(&self) -> &NameSet {
        &self.names
    }

    /// Whether the current directory itself was designated, which subsumes every name.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn is_here(&self) -> bool {
        self.here
    }

    /// Whether the line designated nothing.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        !self.here && self.names.is_empty()
    }
}

/// **What the shell expanded, handed to the planner.**
///
/// The shell expands *before* it plans, which is also what Unix does, so there is no divergence to
/// earn here. The structural consequence is that [`crate::plan_against`] must see the **set** rather than
/// the pattern, since the endowment is the set; this is that argument, and the positional index is
/// carried so the placement stays explicit rather than being inferred from which slot happens to
/// want a name.
///
/// Name: provisional.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub struct Expansion {
    at: Option<usize>,
    names: NameSet,
    /// `Some(here)` when this is a [`Designation`] rather than an expansion, whose names are
    /// `names`. One `NameSet` shared by both rather than a second one beside it, because an
    /// `Expansion` is copied through the shell's deepest frames by value, and a second set there is
    /// enough to overflow a small stack.
    words: Option<bool>,
}

impl Expansion {
    /// Nothing on the line was a pattern, so every token stands for itself.
    ///
    /// Name: provisional.
    pub const fn none() -> Self {
        Expansion {
            at: None,
            names: NameSet::empty(),
            words: None,
        }
    }

    /// **What a line's words designate, for a program that hears words**. No
    /// positional is expanded on such a line, so this and [`Expansion::new`] never meet.
    ///
    /// Name: provisional.
    pub const fn designated(words: Designation) -> Self {
        Expansion {
            at: None,
            names: words.names,
            words: Some(words.here),
        }
    }

    /// The designation, if the shell resolved the line's words.
    ///
    /// Name: provisional.
    pub fn designation(&self) -> Option<Designation> {
        self.words.map(|here| Designation {
            names: self.names,
            here,
        })
    }

    /// The positional at `index` was a pattern, and these are the names it matched.
    ///
    /// Name: ratified 2026-11-20 (UTC).
    pub fn new(index: usize, names: NameSet) -> Self {
        Expansion {
            at: Some(index),
            names,
            words: None,
        }
    }

    /// The names for the positional at `index`, if that is the one the shell expanded.
    ///
    /// Name: provisional.
    pub fn for_positional(&self, index: usize) -> Option<NameSet> {
        (self.at == Some(index)).then_some(self.names)
    }
}

#[cfg(kani)]
mod verification;

#[cfg(test)]
mod tests {
    use super::*;

    /// A name one byte longer than a grant carries.
    const TOO_LONG: [u8; MAXIMUM_NAME_BYTES + 1] = [b'x'; MAXIMUM_NAME_BYTES + 1];

    /// Each cause of a full set prints its own line, in the lower case and without the period the
    /// errors decision asks for, and `Display` prints that line.
    #[test]
    fn each_name_set_cause_prints_its_own_line() {
        extern crate std;
        use std::string::ToString;
        let causes = [
            NameSetError::NotAName,
            NameSetError::AlreadyHeld,
            NameSetError::TooManyNames,
            NameSetError::TooManyBytes,
        ];
        for (i, a) in causes.iter().enumerate() {
            let m = a.message();
            assert!(
                m.starts_with(|c: char| c.is_ascii_lowercase()),
                "{a:?}: {m}"
            );
            assert!(!m.ends_with('.'), "{a:?}: {m}");
            assert_eq!(a.to_string(), m);
            for b in &causes[i + 1..] {
                assert_ne!(m, b.message(), "{a:?} and {b:?} print the same line");
            }
        }
        assert_eq!(
            NameSetError::TooManyNames.message(),
            "that matches more names than one grant carries"
        );
    }

    /// Drive the expander over a listing, the way both `echo` and the planner do.
    fn expand(pattern: &[u8], listing: &[(&[u8], bool)]) -> Result<NameSet, Error> {
        let mut e = Expander::new(pattern);
        for &(name, is_directory) in listing {
            e.offer(name, is_directory);
        }
        e.finish()
    }

    const DIRECTORY_LISTING: [(&[u8], bool); 4] = [
        (b"one.txt", false),
        (b"two.txt", false),
        (b"three.log", false),
        (b"logs", true),
    ];

    /// The base case, and the one every claim below is a variation on: the set is what matched, in
    /// listing order, and the entry type rides along because the caretaker serves the listing.
    #[test]
    fn the_set_is_what_matched_and_nothing_else() {
        let set = expand(b"*.txt", &DIRECTORY_LISTING).unwrap();
        assert_eq!(set.len(), 2);
        assert!(set.contains(b"one.txt") && set.contains(b"two.txt"));
        assert!(
            !set.contains(b"three.log"),
            "a name in the same directory that did not match is not in the grant",
        );
        assert_eq!(set.only(), None, "two names is not one name");

        let directories = expand(b"log*", &DIRECTORY_LISTING).unwrap();
        assert_eq!(directories.len(), 1);
        assert_eq!(directories.only(), Some(&b"logs"[..]));
        assert_eq!(directories.iter().next(), Some((&b"logs"[..], true)));
    }

    /// **A pattern that matched nothing is a refusal.** zsh's default, not bash's, and the reason is
    /// in [`Expander::finish`]: the expansion is the grant, so an empty expansion is an empty grant.
    #[test]
    fn a_pattern_that_matched_nothing_refuses_rather_than_passing_itself_through() {
        assert_eq!(expand(b"*.rs", &DIRECTORY_LISTING), Err(Error::NoMatch));
        assert!(!Error::NoMatch.message().contains("denied"));
        // A pattern is a well-formed component, so bash's pass-through would grant a name nobody
        // has yet.
        assert!(
            crate::is_valid_file_name(b"*.rs"),
            "if this ever becomes false, the refusal above is still right for the other reason",
        );
    }

    /// **The bound is loud.** Seventeen matches is a refusal with nothing granted, never sixteen
    /// names quietly handed over.
    #[test]
    fn more_matches_than_the_bound_is_a_refusal_and_not_a_truncation() {
        let mut names = [[b'a'; 3]; MAXIMUM_NAMES + 1];
        for (i, n) in names.iter_mut().enumerate() {
            n[1] = b'a' + (i / 10) as u8;
            n[2] = b'0' + (i % 10) as u8;
        }
        let listing: [(&[u8], bool); MAXIMUM_NAMES + 1] =
            core::array::from_fn(|i| (&names[i][..], false));
        assert_eq!(expand(b"a*", &listing), Err(Error::TooManyNames));
        // Exactly the bound is fine: this is a ceiling that is met, not one with slack in it.
        assert_eq!(
            expand(b"a*", &listing[..MAXIMUM_NAMES]).unwrap().len(),
            MAXIMUM_NAMES
        );
    }

    /// A name that matched and cannot travel in a grant is a refusal too, for the same reason: the
    /// grant would otherwise be a prefix of what the command matched.
    #[test]
    fn a_matched_name_too_long_to_grant_refuses_the_whole_expansion() {
        let listing: [(&[u8], bool); 2] = [(b"one.txt", false), (&TOO_LONG, false)];
        assert_eq!(expand(b"*", &listing), Err(Error::MatchNotNameable));
    }

    /// The dot rule, which is a policy about **how much a default grants** rather than a matching
    /// fact: `rm *` must not reach a dotfile nobody typed.
    #[test]
    fn a_bare_star_does_not_reach_a_dotfile() {
        let listing: [(&[u8], bool); 2] = [(b".config", false), (b"visible", false)];
        let set = expand(b"*", &listing).unwrap();
        assert_eq!(set.only(), Some(&b"visible"[..]));
        assert_eq!(
            expand(b".*", &listing).unwrap().only(),
            Some(&b".config"[..]),
            "asking for them by name is how you take the larger grant",
        );
    }

    /// A batch in which a short name displaced a long one holds exactly what a set built name by
    /// name holds, so the two compare equal.
    #[test]
    fn a_batch_built_by_displacement_equals_the_same_names_pushed() {
        let long = [b'z'; 200];
        let mut batch = BatchExpander::new(b"*", Resume::Start);
        batch.offer(&long, false);
        for name in [&b"b"[..], b"c", b"d", b"e", b"f", b"g", b"h"] {
            batch.offer(name, true);
        }
        // The ninth match sorts before the long name and displaces it.
        batch.offer(b"a", false);
        let batch = batch.finish().unwrap();
        let mut pushed = NameSet::empty();
        pushed.try_push(b"a", false).unwrap();
        for name in [&b"b"[..], b"c", b"d", b"e", b"f", b"g", b"h"] {
            pushed.try_push(name, true).unwrap();
        }
        assert_eq!(batch.names, pushed);
    }

    /// A name the planner refuses typed in full is refused when a pattern matches it, too.
    #[test]
    fn a_match_the_planner_would_refuse_typed_is_refused() {
        let listing: [(&[u8], bool); 2] = [(b"a:b", false), (b"ab", false)];
        assert_eq!(expand(b"a*", &listing), Err(Error::MatchNotNameable));
    }

    /// A listing that offered `.` and `..` would hand `.*` a parent's authority, so the line
    /// refuses rather than grant either. A listing that leaves them out never meets this.
    #[test]
    fn dot_and_dot_dot_in_a_listing_refuse_rather_than_grant() {
        let listing: [(&[u8], bool); 3] = [(b".", true), (b"..", true), (b".config", false)];
        assert_eq!(expand(b".*", &listing), Err(Error::MatchNotNameable));
        assert_eq!(expand(b"*", &listing), Err(Error::NoMatch));
    }

    /// A pattern lives in the **last** component or nowhere, because selecting directories to walk
    /// is an authority question and not a matching one.
    #[test]
    fn a_pattern_may_only_be_the_last_component() {
        assert_eq!(last_component_has_magic(b"*.txt"), Ok(true));
        assert_eq!(last_component_has_magic(b"logs/*.txt"), Ok(true));
        assert_eq!(last_component_has_magic(b"report.txt"), Ok(false));
        assert_eq!(last_component_has_magic(b"logs/report.txt"), Ok(false));
        assert_eq!(
            last_component_has_magic(b"*/report.txt"),
            Err(Error::PatternInPath)
        );
        assert_eq!(
            last_component_has_magic(b"a/*/b"),
            Err(Error::PatternInPath)
        );
        // The refusals a path already has still come first: the token is parsed before anything
        // asks whether it has magic in it.
        assert_eq!(
            last_component_has_magic(b"/*/report.txt"),
            Err(Error::PatternInPath)
        );
        // An absolute pattern is an ordinary pattern, expanded against the directory its leading
        // path names, which for a leading `/` is the holder's own root.
        assert_eq!(last_component_has_magic(b"/etc/*"), Ok(true));
    }

    /// An expansion is placed at the positional it came from, and nowhere else.
    #[test]
    fn an_expansion_belongs_to_one_positional() {
        let set = NameSet::one(b"x", false).unwrap();
        let e = Expansion::new(1, set);
        assert_eq!(e.for_positional(0), None);
        assert_eq!(e.for_positional(1).unwrap().only(), Some(&b"x"[..]));
        assert_eq!(Expansion::none().for_positional(0), None);
    }

    /// The hand-written `Debug` impls exist so a failing assertion prints names instead of zero
    /// padding, so they are pinned exactly, like a message: a `Name` prints as the name, a
    /// `NameSet` as the list. Captured into a buffer because this crate has no allocator, in
    /// tests or out.
    #[test]
    fn names_and_sets_debug_as_what_they_hold() {
        use core::fmt::Write;
        struct Buf {
            bytes: [u8; 64],
            n: usize,
        }
        impl Write for Buf {
            fn write_str(&mut self, s: &str) -> core::fmt::Result {
                let b = s.as_bytes();
                self.bytes[self.n..self.n + b.len()].copy_from_slice(b);
                self.n += b.len();
                Ok(())
            }
        }
        let assert_debug = |v: &dyn core::fmt::Debug, want: &str| {
            let mut buf = Buf {
                bytes: [0; 64],
                n: 0,
            };
            write!(buf, "{v:?}").unwrap();
            assert_eq!(core::str::from_utf8(&buf.bytes[..buf.n]), Ok(want));
        };
        assert_debug(&Name::new(b"a.txt").unwrap(), "\"a.txt\"");
        // The set renders its names as byte lists, not through `Name`'s impl: `iter` yields
        // `&[u8]`, and a slice debugs as numbers. Pinned as it is; if the set is ever taught to
        // print `["a.txt", "logs"]`, this is the test that says so on purpose.
        let set = expand(b"*", &[(b"a.txt", false), (b"logs", true)]).unwrap();
        assert_debug(&set, "[\"a.txt\", \"logs\"]");
    }

    // ---- batching at the bound ----

    /// **Twenty names in one directory, listed in an order that is deliberately not sorted.** A
    /// batch that took the first eight the directory yielded would answer differently from one that
    /// took the eight smallest, which is what makes the ordering claims below claims.
    const TWENTY: [&[u8]; 20] = [
        b"b13.txt", b"b06.txt", b"b15.txt", b"b16.txt", b"b17.txt", b"b18.txt", b"b19.txt",
        b"b00.txt", b"b01.txt", b"b02.txt", b"b03.txt", b"b04.txt", b"b05.txt", b"b14.txt",
        b"b07.txt", b"b08.txt", b"b09.txt", b"b10.txt", b"b11.txt", b"b12.txt",
    ];

    /// Which of [`TWENTY`] this is, as a bit, for the seen-mask the sweeps keep. This crate has no
    /// allocator, in tests or out, so "every name exactly once" is twenty bits rather than a sorted
    /// vector.
    fn side(name: &[u8]) -> u32 {
        let i = TWENTY
            .iter()
            .position(|n| *n == name)
            .expect("a batch named something that is not in the directory");
        1 << i
    }

    /// One batch over a listing, the way the shell's sweep drives it.
    fn batch(pattern: &[u8], resume: Resume, listing: &[(&[u8], bool)]) -> Result<Batch, Error> {
        let mut e = BatchExpander::new(pattern, resume);
        for &(name, is_directory) in listing {
            e.offer(name, is_directory);
        }
        e.finish()
    }

    /// [`TWENTY`] as a listing.
    fn twenty() -> [(&'static [u8], bool); 20] {
        core::array::from_fn(|i| (TWENTY[i], false))
    }

    /// **The headline: a match too large to hand over is batched instead of refused**, and the
    /// batches partition the match exactly. No name is designated twice and none is dropped, which
    /// is the property [`Error::TooManyNames`] was protecting by refusing outright.
    #[test]
    fn batches_partition_the_match_with_no_name_taken_twice_or_dropped() {
        let listing = twenty();
        assert_eq!(
            expand(b"b*.txt", &listing),
            Err(Error::TooManyNames),
            "unbatched, this is the refusal batching exists to answer",
        );

        let mut seen = 0u32;
        let mut sizes = [0usize; 8];
        let mut batches = 0usize;
        let mut resume = Resume::Start;
        // Bounded so a resume rule that failed to advance fails this test instead of hanging it.
        for _ in 0..8 {
            let b = batch(b"b*.txt", resume, &listing).expect("a batch of a matching pattern");
            sizes[batches] = b.names.len();
            batches += 1;
            for (name, _) in b.names.iter() {
                let bit = side(name);
                assert_eq!(seen & bit, 0, "a name appeared in two batches");
                seen |= bit;
            }
            match b.next_resume() {
                Some(r) => resume = r,
                None => break,
            }
        }
        assert_eq!(batches, 3, "twenty names is eight, eight and four");
        assert_eq!(sizes[..3], [MAXIMUM_NAMES, MAXIMUM_NAMES, 4]);
        assert_eq!(seen, (1 << 20) - 1, "the batches are not the match");
    }

    /// A batch is the smallest names **in order**, not the first ones the directory yielded, and
    /// that is what makes its last name a boundary rather than a guess.
    #[test]
    fn a_batch_is_the_smallest_names_after_the_watermark_in_order() {
        let b = batch(b"b*.txt", Resume::Start, &twenty()).unwrap();
        let mut prev: &[u8] = b"";
        for (name, _) in b.names.iter() {
            assert!(
                name > prev,
                "a batch is ordered: {name:?} came after {prev:?}"
            );
            prev = name;
        }
        assert_eq!(b.names.iter().next().map(|(n, _)| n), Some(&b"b00.txt"[..]));
        assert_eq!(b.names.last(), Some(&b"b07.txt"[..]));

        // And the second batch continues the ordering rather than restarting it.
        let second = batch(b"b*.txt", b.next_resume().unwrap(), &twenty()).unwrap();
        assert_eq!(
            second.names.iter().next().map(|(n, _)| n),
            Some(&b"b08.txt"[..]),
        );
        assert_eq!(second.names.last(), Some(&b"b15.txt"[..]));
    }

    /// **The watermark is exclusive**, so the name that ended one batch is not in the next. An
    /// inclusive bound would grant it twice, and for `rm` the second grant would name a file that
    /// the first batch has already removed.
    #[test]
    fn the_watermark_is_exclusive() {
        let listing: [(&[u8], bool); 3] = [(b"a", false), (b"b", false), (b"c", false)];
        let b = batch(b"*", Resume::After(Name::new(b"a").unwrap()), &listing).unwrap();
        assert_eq!(b.names.len(), 2);
        assert!(!b.names.contains(b"a") && b.names.contains(b"b"));
        assert!(
            !b.more,
            "three names is one batch even resumed from the first"
        );
    }

    /// **`more` is a fact about what is left, not about how full the batch is.** Exactly a batch's
    /// worth of matches ends the sweep in one round; one more starts a second.
    #[test]
    fn more_says_whether_a_batch_follows() {
        let listing = twenty();
        assert!(
            !batch(b"b*.txt", Resume::Start, &listing[..MAXIMUM_NAMES])
                .unwrap()
                .more
        );
        let over = batch(b"b*.txt", Resume::Start, &listing[..MAXIMUM_NAMES + 1]).unwrap();
        assert!(over.more);
        assert_eq!(over.names.len(), MAXIMUM_NAMES);
        assert_eq!(
            over.next_resume(),
            Name::new(over.names.last().unwrap()).map(Resume::After),
        );
    }

    /// **The case a directory cursor would get wrong**, and the whole reason [`Resume`] is a name.
    ///
    /// A batched `rm` removes what each batch designated, so the directory the next batch enumerates
    /// is missing every name granted so far and every later entry has shifted. Resuming by name
    /// sweeps it exactly once; resuming by position would skip or repeat.
    #[test]
    fn a_sweep_of_a_shrinking_directory_takes_every_name_once() {
        let mut live: [Option<&[u8]>; 20] = core::array::from_fn(|i| Some(TWENTY[i]));
        let mut seen = 0u32;
        let mut resume = Resume::Start;
        for _ in 0..8 {
            let mut e = BatchExpander::new(b"b*.txt", resume);
            for name in live.iter().flatten() {
                e.offer(name, false);
            }
            let b = e.finish().unwrap();
            for (name, _) in b.names.iter() {
                let bit = side(name);
                assert_eq!(
                    seen & bit,
                    0,
                    "a shrinking directory handed a name over twice"
                );
                seen |= bit;
                // The command runs: every name it was granted is gone before the next enumeration.
                live[bit.trailing_zeros() as usize] = None;
            }
            match b.next_resume() {
                Some(r) => resume = r,
                None => break,
            }
        }
        assert_eq!(seen, (1 << 20) - 1, "the sweep left names behind");
        assert!(live.iter().all(Option::is_none));
    }

    /// **An empty first batch is still `NoMatch`; an empty later one is the end.** Backwards, this
    /// prints "no name here matches that pattern" at the end of a sweep that worked.
    #[test]
    fn an_empty_batch_means_the_end_only_when_it_is_a_continuation() {
        let listing: [(&[u8], bool); 1] = [(b"a.txt", false)];
        assert_eq!(batch(b"*.rs", Resume::Start, &listing), Err(Error::NoMatch));
        let done = batch(b"*", Resume::After(Name::new(b"a.txt").unwrap()), &listing).unwrap();
        assert!(done.names.is_empty() && !done.more);
        assert_eq!(done.next_resume(), None);
    }

    /// **A set is bounded by its bytes as well as its count**: two of the longest
    /// names fit, and a third name of any length is the same refusal as a ninth.
    #[test]
    fn a_set_refuses_past_its_bytes_as_it_does_past_its_count() {
        let a = [b'a'; MAXIMUM_NAME_BYTES];
        let b = [b'b'; MAXIMUM_NAME_BYTES];
        let mut set = NameSet::empty();
        assert!(set.try_push(&a, false).is_ok());
        assert!(set.try_push(&b, true).is_ok());
        assert_eq!(set.total_name_size_bytes(), 2 * MAXIMUM_NAME_BYTES);
        const ROOM: usize = MAXIMUM_NAME_SET_BYTES - 2 * MAXIMUM_NAME_BYTES;
        let fits = [b'c'; ROOM];
        let over = [b'c'; ROOM + 1];
        assert_eq!(
            set.try_push(&over, false),
            Err(NameSetError::TooManyBytes),
            "one byte past MAXIMUM_NAME_SET_BYTES"
        );
        assert!(
            set.try_push(&fits, false).is_ok(),
            "and the rest fits exactly"
        );
        assert_eq!(set.total_name_size_bytes(), MAXIMUM_NAME_SET_BYTES);
        let got: [(&[u8], bool); 3] = [(&a, false), (&b, true), (&fits, false)];
        assert!(set.iter().eq(got.iter().copied()), "{set:?}");
        let listing: [(&[u8], bool); 3] = [(&a, false), (&b, false), (&over, false)];
        assert_eq!(expand(b"*", &listing), Err(Error::TooManyNames));
    }

    /// **A batch is a prefix of the ordering even when its bytes, not its count, end it.** With a
    /// long name left out for room, a short name sorting after it must be left out too, or the next
    /// batch would resume after the short one and the long one would never be designated by any
    /// batch. The listing is in an order that tempts exactly that.
    #[test]
    fn a_batch_cut_by_bytes_is_still_a_prefix_of_the_ordering() {
        let a = [b'a'; MAXIMUM_NAME_BYTES];
        let b = [b'b'; MAXIMUM_NAME_BYTES];
        let c = [b'c'; MAXIMUM_NAME_BYTES];
        let listing: [(&[u8], bool); 4] = [(&c, false), (&a, false), (&b, false), (b"d", false)];
        let first = batch(b"*", Resume::Start, &listing).unwrap();
        let want: [(&[u8], bool); 2] = [(&a, false), (&b, false)];
        assert!(
            first.names.iter().eq(want.iter().copied()),
            "{:?}",
            first.names
        );
        assert!(first.more);
        let second = batch(b"*", first.next_resume().unwrap(), &listing).unwrap();
        let want: [(&[u8], bool); 2] = [(&c, false), (b"d", false)];
        assert!(
            second.names.iter().eq(want.iter().copied()),
            "{:?}",
            second.names
        );
        assert!(!second.more);
        // And a long name that displaces held ones for room still leaves out only names after
        // what is kept.
        // Each short name is long enough that the four together are over MAXIMUM_NAME_SET_BYTES.
        const SHORT: usize = (MAXIMUM_NAME_SET_BYTES - 2 * MAXIMUM_NAME_BYTES) / 2 + 1;
        let mut b1 = [b'1'; SHORT];
        b1[0] = b'b';
        let mut b2 = [b'2'; SHORT];
        b2[0] = b'b';
        let listing: [(&[u8], bool); 4] = [(&b1, false), (&c, false), (&b, false), (&b2, false)];
        let first = batch(b"*", Resume::Start, &listing).unwrap();
        let mut held = first.names.iter().map(|(n, _)| n);
        assert_eq!(held.next(), Some(&b1[..]));
        assert_eq!(held.next(), Some(&b2[..]));
        assert_eq!(held.next(), Some(&b[..]));
        assert_eq!(held.next(), None, "c belongs to the next batch");
    }

    /// **Batching does not soften the other refusal.** A matched name that cannot travel in a grant
    /// stops the sweep, because a batch missing a name the pattern matched is the silent prefix this
    /// mechanism exists to refuse. Batching splits an authority; it never shrinks one.
    #[test]
    fn a_batch_still_refuses_a_match_it_cannot_name() {
        let listing: [(&[u8], bool); 2] = [(b"one.txt", false), (&TOO_LONG, false)];
        assert_eq!(
            batch(b"*", Resume::Start, &listing),
            Err(Error::MatchNotNameable),
        );
    }

    /// Membership is decided in one place, so a batched line and an unbatched one designate the same
    /// names: the dot rule and the type bit hold identically under batching.
    #[test]
    fn a_batch_designates_what_an_expansion_would() {
        let listing: [(&[u8], bool); 3] = [(b".config", false), (b"visible", false), (b"d", true)];
        let b = batch(b"*", Resume::Start, &listing).unwrap();
        assert_eq!(
            b.names.len(),
            2,
            "the dot rule is the expander's, not the collector's",
        );
        assert!(!b.names.contains(b".config"));
        let mut it = b.names.iter();
        assert_eq!(it.next(), Some((&b"d"[..], true)));
        assert_eq!(it.next(), Some((&b"visible"[..], false)));
    }

    /// A listing that offers the same name twice (`READDIR` re-reads the directory per round, so a
    /// name added or removed mid-listing can be seen twice) must not put it in the grant twice.
    #[test]
    fn a_name_offered_twice_is_in_the_set_once() {
        let listing: [(&[u8], bool); 3] = [(b"a.txt", false), (b"a.txt", false), (b"b.txt", false)];
        assert_eq!(expand(b"*.txt", &listing).unwrap().len(), 2);
    }

    /// A batch keeps each name's entry type with the name when it slides a larger one up to make
    /// room, so a directory that sorts into the middle is still a directory.
    #[test]
    fn a_name_sorted_into_the_middle_keeps_its_own_entry_type() {
        let listing: [(&[u8], bool); 3] =
            [(b"b3.txt", true), (b"b1.txt", false), (b"b2.txt", true)];
        let b = batch(b"b*.txt", Resume::Start, &listing).unwrap();
        let mut it = b.names.iter();
        assert_eq!(it.next(), Some((&b"b1.txt"[..], false)));
        assert_eq!(it.next(), Some((&b"b2.txt"[..], true)));
        assert_eq!(it.next(), Some((&b"b3.txt"[..], true)));
    }

    #[test]
    fn an_empty_set_has_no_last_name_and_here_is_remembered() {
        assert_eq!(NameSet::empty().last(), None);
        let mut d = Designation::none();
        assert!(!d.is_here());
        d.designate_here();
        assert!(d.is_here());
    }

    /// **A full set names the bound it met**: the count before the bytes, so a ninth short name
    /// is [`NameSetError::TooManyNames`] whatever room its bytes would leave.
    #[test]
    fn a_full_set_says_which_bound_it_met() {
        let mut set = NameSet::empty();
        for k in 0..MAXIMUM_NAMES {
            assert!(set.try_push(&[b'a' + k as u8], false).is_ok());
        }
        assert_eq!(set.try_push(b"z", false), Err(NameSetError::TooManyNames));
        // A held name is that cause before the set is counted, and a name no grant carries is
        // that cause before either.
        assert_eq!(set.try_push(b"a", false), Err(NameSetError::AlreadyHeld));
        assert_eq!(set.try_push(b"", false), Err(NameSetError::NotAName));
        assert_eq!(set.len(), MAXIMUM_NAMES);
    }

    /// **A name that cannot travel in a grant is refused by the set itself**, even into an empty set
    /// with room to spare. [`NameSet::one`] reaches `push` without the expander's own check, so
    /// this is the only thing between a token too long for a grant and a set holding it.
    #[test]
    fn a_set_refuses_a_name_no_grant_carries() {
        assert!(NameSet::one(&TOO_LONG, false).is_none());
        assert!(NameSet::one(b"a/b", false).is_none());
        let mut set = NameSet::empty();
        assert_eq!(set.try_push(&TOO_LONG, false), Err(NameSetError::NotAName));
        assert!(set.is_empty(), "a refused name was kept");
        assert!(set.try_push(b"a", false).is_ok());
        assert_eq!(
            set.try_push(b"a", true),
            Err(NameSetError::AlreadyHeld),
            "a name is held once"
        );
        assert_eq!(set.len(), 1);
    }
}
