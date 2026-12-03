//! **Whether a line can be granted**: `plan` and its variants, the stream checks,
//! `check_chain`, and the placing of a line's tokens into the slots a manifest declares.
//!
//! The crate root re-exports every public item.
//!
//! Name: provisional (milestone 842 (the grant-plan crate root is split along its seams), 2026-10-11), as are its sibling modules' names.

use crate::expansion::{Expansion, Name, NameSet};
use crate::line::{Sink, Source};
use crate::{
    CapabilityKind, DirectoryGrant, DirectoryGrantDeclaration, Endowment, Error, FileGrant,
    FileGrantDeclaration, InputDeclaration, Manifest, MemoryGrantDeclaration, ParsedInvocation,
    ProgramArgumentDeclaration, ShellHoldings, check_words, expansion, line, navigation, parse_u64,
};

/// **What the operators decided for this stage**: which capability its output slot gets and which
/// its input slot gets. [`line::split`] and the shell between them produce it; [`plan_against_with_streams`] checks
/// it against the program's manifest.
///
/// It is a pair rather than two arguments because the two are one question asked in two directions,
/// and because a stage in the middle of a pipeline has both.
///
/// Name: provisional.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub struct Streams {
    /// Where the program's standard output goes.
    pub(crate) sink: Sink,
    /// Where the program's standard input comes from.
    pub(crate) source: Source,
    /// **The file a `2>` named, and what it does to what is in it**, or `None` for a line with no
    /// `2>` on it. It is the *question* the line asked; [`Endowment::diagnostics`] is the answer,
    /// because whether there is a second stream at all is the manifest's to say.
    pub(crate) diagnostics: Option<(FileGrant, line::Mode)>,
}

/// The constructor and the accessors are provisional names.
impl Streams {
    /// A stage's two streams, with no `2>` on the line.
    ///
    /// Name: provisional.
    pub const fn new(sink: Sink, source: Source) -> Self {
        Streams {
            sink,
            source,
            diagnostics: None,
        }
    }

    /// Where the program's standard output goes.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn sink(&self) -> Sink {
        self.sink
    }

    /// Send the program's standard output to `sink`.
    ///
    /// Name: provisional.
    pub fn set_sink(&mut self, sink: Sink) {
        self.sink = sink;
    }

    /// Where the program's standard input comes from.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn source(&self) -> Source {
        self.source
    }

    /// Take the program's standard input from `source`.
    ///
    /// Name: provisional.
    pub fn set_source(&mut self, source: Source) {
        self.source = source;
    }

    /// The file a `2>` named and what it does to what is in it, or `None`.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn diagnostics(&self) -> Option<(FileGrant, line::Mode)> {
        self.diagnostics
    }

    /// Record the file a `2>` named, or `None` for a line with none.
    ///
    /// Name: provisional.
    pub fn set_diagnostics(&mut self, diagnostics: Option<(FileGrant, line::Mode)>) {
        self.diagnostics = diagnostics;
    }
}

/// Check a parsed invocation against a program's manifest and produce the exact [`Endowment`] to
/// grant, or the [`Error`] to print. The whole authority decision lives here: after this returns
/// `Ok`, the shell grants precisely what the `Endowment` names and the child can reach nothing
/// else. The caller resolves the program and supplies its manifest; a composer passes a
/// component's own. `expanded` is what the
/// line's patterns matched, since the endowment is the set; [`Expansion::none`] for a line with no
/// pattern.
///
/// **This is where the positional tokens acquire meaning**, in the order typed: the integer
/// argument first if the manifest declares one, then the file. A token past the last declared slot
/// is a refusal. Placement is by index, and the [`Expansion`] is keyed to it: a pattern with no
/// expansion is [`Error::Unexpanded`], and a token with no magic never consults the expansion.
///
/// The holdings, the expansion and the streams arrive by reference: each is a kilobyte or more on a
/// `no_std` stack, and the size test in this crate pins them.
///
/// # Errors
///
/// The refusals of [`plan_against_with_streams`], with no operators on the line.
///
///
/// Name: provisional.
#[doc = include_str!("planning/plan_against_example.md")]
pub fn plan_against(
    run: &ParsedInvocation<'_>,
    m: Manifest,
    shell_holdings: &ShellHoldings,
    expanded: &Expansion,
) -> Result<Endowment, Error> {
    plan_against_with_streams(run, m, shell_holdings, expanded, &Streams::default())
}

/// [`plan_against`], with the operators' answer. The one that does the work; the other two are the
/// spellings without a pipeline on the line.
///
/// # Errors
///
/// The first [`Error`] the line meets, in this order:
///
/// - the quotes, as [`word::Word::read`](crate::word::Word::read) refuses them;
/// - more tokens than [`MAXIMUM_POSITIONALS`](crate::MAXIMUM_POSITIONALS)
///   ([`Error::Unexpected`]), and then an option the manifest does not declare
///   ([`Error::NoSuchOption`]), for a program that does not hear words;
/// - each slot the manifest declares, in turn: the integer argument or the words, the file, the
///   directory and the input operand, each with its own `Required`, `Forbidden` and naming
///   refusals, and [`Error::NoSuchCapability`] when the shell holds nothing to grant from;
/// - a token no slot takes: [`Error::ProgramArgumentForbidden`], [`Error::FileForbidden`] or
///   [`Error::Unexpected`];
/// - the memory grant: [`Error::MemoryGrantForbidden`], [`Error::MemoryGrantRequired`] or
///   [`Error::MemoryGrantOutOfRange`];
/// - the streams, as the operators asked for them: [`Error::NotAByteStream`],
///   [`Error::NoDiagnosticStream`], [`Error::InputRequired`] and [`Error::InputForbidden`].
///
/// Name: ratified 2026-11-20 (UTC).
pub fn plan_against_with_streams(
    run: &ParsedInvocation<'_>,
    m: Manifest,
    shell_holdings: &ShellHoldings,
    expanded: &Expansion,
    streams: &Streams,
) -> Result<Endowment, Error> {
    // **A line whose quotes do not make sense is answered before anything else**,
    // because every other refusal below is a sentence about a word, and this is the one that says
    // the words could not be read. Ordering it after "no such program" would name a program the
    // user did not type.
    if let Some(r) = run.misquoted {
        return Err(r);
    }

    // A flag nothing knows, or a token past what any manifest could hold. Nothing about this
    // program's declaration can rescue it, so it is answered before the slots are filled.
    //
    // **Not for a program that hears words**: its line is its argv, a flag-shaped token is
    // one of its words, and the shell has no business refusing an option it never had to know.
    let words = m.program_argument.hears_words();
    if run.unexpected.is_some() && !words {
        return Err(Error::Unexpected);
    }

    // The options, before any grant is placed: a letter this program does not declare is a refusal
    // at the prompt, never a letter passed along for the program to ignore. It comes first because
    // one of them may *widen the directory grant* below, so the line has to be known-good before
    // anything is decided about how much authority it moves.
    let short_options = plan_options(run, &m, words)?;

    let position = run.positionals();
    let mut next = 0usize;

    // The argument takes the first positional, and it must be an integer: for a program that takes
    // an integer and no file, `demo eight` is a missing argument, not a file named "eight".
    //
    // A pattern can never land here by accident: every magic byte (`*`, `?`, `[`, `\`) is a
    // non-digit, so `parse_u64` refuses a pattern before the expansion is ever consulted, and
    // `demo *` is "needs an integer argument" rather than a grant of anything.
    let program_argument = plan_program_argument(run, &m, position, &mut next)?;

    // The file grant takes the next positional. The name is the whole designation; the direction
    // comes from the manifest, which is why `wc report.txt` reads and `tee report.txt` writes
    // without the human typing a mode.
    let file = plan_file(&m, position, &mut next, shell_holdings, expanded)?;

    // The directory grant takes the next positional, and it is resolved exactly as a file grant is:
    // the leading path is walked here, once, against where the shell is standing now, and the
    // result is recorded as a value. The child is handed a capability to the directory the names
    // are **in**, plus the names, because taking a name away is an operation on the directory that
    // holds it and no per-file capability can express it. See [`DirectoryGrantDeclaration`].
    let directory = plan_directory_grant(
        &m,
        short_options,
        position,
        &mut next,
        shell_holdings,
        expanded,
    )?;

    // **A program that hears words is granted what its words designate**: one directory grant at the
    // shell's current directory, filtered to the designated names, or the whole directory when a
    // word was `.`. A line that designated nothing grants nothing. What the grant may do is the manifest's [`WordGrant`], which the shell
    // turns into rights and the progenitor clamps to the manifest it endows.
    let directory = words_directory_grant(&m, shell_holdings, expanded, directory)?;

    // The input operand: `wc report.txt` is `wc < report.txt` with the operator left out, which is
    // unambiguous because no manifest declares both a file and an input
    // (`no_program_declares_both_a_file_and_an_input`). An argument and an input compose by fixed
    // order. An explicit `<` wins, and the operand is then unplaceable below.
    let mut streams = *streams;
    plan_input_operand(
        &m,
        &mut streams,
        position,
        &mut next,
        shell_holdings,
        expanded,
    )?;

    // Anything left designates a slot this program does not have.
    if let Some(&extra) = position.get(next) {
        return Err(unplaceable(extra, m));
    }

    // The memory grant. A flag, not a position, so it is checked last: it cannot be confused with
    // anything and it should not shadow a refusal about a resource.
    let memory_pages = plan_memory_grant(run, &m)?;

    let diagnostics = check_streams(m, streams)?;

    Ok(Endowment {
        manifest: m,
        program_argument,
        memory_grant_pages: memory_pages,
        file,
        directory,
        short_options,
        sink: streams.sink,
        source: streams.source,
        diagnostics,
        reports: m.reports,
        interruptible: m.interruptible,
        writes_while_reading: matches!(
            m.input,
            InputDeclaration::Required {
                writes_while_reading: true
            }
        ),
    })
}

/// [`plan_against_with_streams`]'s options: each letter on the line as its bit in `m`'s short options, or
/// [`Error::NoSuchOption`]. A program that hears words has none.
fn plan_options(run: &ParsedInvocation<'_>, m: &Manifest, words: bool) -> Result<u64, Error> {
    let mut short_options = 0u64;
    for &letter in run.short_options().iter().filter(|_| !words) {
        let bit = m
            .short_options
            .letters()
            .iter()
            .position(|&d| d == letter)
            .ok_or(Error::NoSuchOption)?;
        short_options |= 1 << bit;
    }
    Ok(short_options)
}

/// [`plan_against_with_streams`]'s integer argument, taken from the positional at `next`.
fn plan_program_argument(
    run: &ParsedInvocation<'_>,
    m: &Manifest,
    position: &[&[u8]],
    next: &mut usize,
) -> Result<u64, Error> {
    let program_argument = match m.program_argument {
        ProgramArgumentDeclaration::Required => {
            let first = position.get(*next).ok_or(Error::ProgramArgumentRequired)?;
            let v = parse_u64(first).ok_or(Error::ProgramArgumentRequired)?;
            *next += 1;
            v
        }
        ProgramArgumentDeclaration::Forbidden => 0,
        // Every positional is a word of the argv the shell assembles at spawn ([`argv`]), so none
        // is left to place and none is unplaceable.
        ProgramArgumentDeclaration::Words(_) => {
            check_words(run.line())?;
            *next = position.len();
            0
        }
    };
    Ok(program_argument)
}

/// [`plan_against_with_streams`]'s file grant, designated by the positional at `next`.
fn plan_file(
    m: &Manifest,
    position: &[&[u8]],
    next: &mut usize,
    shell_holdings: &ShellHoldings,
    expanded: &Expansion,
) -> Result<Option<FileGrant>, Error> {
    let file = match m.file {
        FileGrantDeclaration::Forbidden => None,
        FileGrantDeclaration::Required { writable } => {
            let token = *position.get(*next).ok_or(Error::FileRequired)?;
            let at = *next;
            *next += 1;
            // What the shell holds decides whether the designation can be backed at all, and it
            // wins over the name's shape: "there is nothing I hold that could grant this" is a
            // bigger fact than "and that name is too long".
            if !shell_holdings.directory {
                return Err(Error::NoSuchCapability(CapabilityKind::File));
            }
            let (side, directory, names) = designate(token, at, shell_holdings, expanded)?;
            // One file, so a pattern that matched more than one has designated something this
            // program cannot be handed. The count is the designation; nothing was denied.
            let name = names.only().ok_or(Error::AmbiguousFile)?;
            Some(FileGrant {
                side,
                directory,
                name: Name::new(name).ok_or(Error::FileNotNameable)?,
                writable,
            })
        }
    };
    Ok(file)
}

/// [`plan_against_with_streams`]'s directory grant, designated by the positional at `next`, widened to the
/// subtree when its recursion option is in `short`.
fn plan_directory_grant(
    m: &Manifest,
    short_options: u64,
    position: &[&[u8]],
    next: &mut usize,
    shell_holdings: &ShellHoldings,
    expanded: &Expansion,
) -> Result<Option<DirectoryGrant>, Error> {
    let directory = match m.directory {
        DirectoryGrantDeclaration::Forbidden => None,
        DirectoryGrantDeclaration::Required { subtree_option } => {
            let token = *position.get(*next).ok_or(Error::DirectoryRequired)?;
            let at = *next;
            *next += 1;
            if !shell_holdings.directory {
                return Err(Error::NoSuchCapability(CapabilityKind::File));
            }
            let (side, directory, names) = designate(token, at, shell_holdings, expanded)?;
            // Typing the recursion option is what widens the capability from "take names out of
            // this directory" to "walk what is under it". A program run without it holds no way to
            // descend, so its recursion is not disabled by a branch anybody has to get right.
            let subtree = match subtree_option {
                Some(letter) => match m.short_options.letters().iter().position(|&d| d == letter) {
                    Some(bit) => short_options & (1 << bit) != 0,
                    // A manifest naming an option it does not declare is a bug in the manifest, and
                    // the safe reading is the narrow one: no widening.
                    None => false,
                },
                None => false,
            };
            Some(DirectoryGrant {
                side,
                directory,
                names,
                subtree,
            })
        }
    };
    Ok(directory)
}

/// The directory grant a program that hears words is given for what they designated, or `dir`
/// unchanged for any other program.
fn words_directory_grant(
    m: &Manifest,
    shell_holdings: &ShellHoldings,
    expanded: &Expansion,
    directory: Option<DirectoryGrant>,
) -> Result<Option<DirectoryGrant>, Error> {
    let directory = match (m.program_argument, expanded.designation()) {
        (ProgramArgumentDeclaration::Words(_), Some(d)) if !d.is_empty() => {
            if !shell_holdings.directory {
                return Err(Error::NoSuchCapability(CapabilityKind::File));
            }
            // The tree the shell stands in, and its position there: under a mount point that is
            // the second tree, from its own root, as every other grant records it.
            let (side, directory) = shell_holdings.serving_tree(&shell_holdings.working_directory);
            Some(DirectoryGrant {
                side,
                directory,
                names: if d.is_here() {
                    NameSet::empty()
                } else {
                    *d.names()
                },
                subtree: true,
            })
        }
        _ => directory,
    };
    Ok(directory)
}

/// [`plan_against_with_streams`]'s input operand: the positional at `next` as `streams`' source, for a
/// program that declares an input and a line with no `<`.
fn plan_input_operand(
    m: &Manifest,
    streams: &mut Streams,
    position: &[&[u8]],
    next: &mut usize,
    shell_holdings: &ShellHoldings,
    expanded: &Expansion,
) -> Result<(), Error> {
    if matches!(m.input, InputDeclaration::Required { .. })
        && matches!(streams.source, Source::None)
        && let Some(&token) = position.get(*next)
    {
        let at = *next;
        *next += 1;
        // What the shell holds decides whether the designation can be backed at all, and it wins
        // over the name's shape, exactly as it does for a file grant.
        if !shell_holdings.directory {
            return Err(Error::NoSuchCapability(CapabilityKind::File));
        }
        let (side, directory, names) = designate(token, at, shell_holdings, expanded)?;
        let name = names.only().ok_or(Error::AmbiguousFile)?;
        streams.source = Source::File(FileGrant {
            side,
            directory,
            name: Name::new(name).ok_or(Error::FileNotNameable)?,
            // A reader reads. The direction is the manifest's here as everywhere else, and
            // `InputDeclaration` has only the one.
            writable: false,
        });
    }
    Ok(())
}

/// [`plan_against_with_streams`]'s memory grant: `--mem` checked against what `m` declares.
fn plan_memory_grant(run: &ParsedInvocation<'_>, m: &Manifest) -> Result<u64, Error> {
    let memory_pages = match (m.memory_grant, run.memory_grant) {
        (MemoryGrantDeclaration::Forbidden, None) => 0,
        (MemoryGrantDeclaration::Forbidden, Some(_)) => return Err(Error::MemoryGrantForbidden),
        (MemoryGrantDeclaration::Required { .. }, None) => {
            return Err(Error::MemoryGrantRequired);
        }
        (
            MemoryGrantDeclaration::Required {
                minimum_pages: minimum,
                maximum_pages: maximum,
            },
            Some(n),
        ) => {
            if n < minimum || n > maximum {
                return Err(Error::MemoryGrantOutOfRange { minimum, maximum });
            }
            n
        }
    };
    Ok(memory_pages)
}

/// **Resolve an output redirection's name into the grant that backs it**.
///
/// `> report.txt` designates a file the same way an operand does: the leading path is walked against
/// where the shell stands **now**, once, and the result is a value. So this is `designate` with the
/// pattern case taken out, because [`line::split`] has already refused a pattern here. The grant is
/// writable: the program is handed a sink, not a file.
///
/// # Errors
///
/// [`Error::NoSuchCapability`] when the shell holds no directory, the refusal of a path
/// that cannot be walked, and [`Error::FileNotNameable`] for a last component that is not a
/// file name.
///
/// Name: ratified 2026-11-20 (UTC).
pub fn output_file_grant(token: &[u8], shell_holdings: &ShellHoldings) -> Result<FileGrant, Error> {
    redirection_file_grant(token, shell_holdings, true)
}

/// **Resolve an input redirection's name into the grant that backs it.** The same walk as
/// [`output_file_grant`], and the grant is read-only: the program is handed a source, not a file.
///
/// # Errors
///
/// The refusals of [`output_file_grant`].
///
/// Name: ratified 2026-11-20 (UTC).
pub fn input_file_grant(token: &[u8], shell_holdings: &ShellHoldings) -> Result<FileGrant, Error> {
    redirection_file_grant(token, shell_holdings, false)
}

fn redirection_file_grant(
    token: &[u8],
    shell_holdings: &ShellHoldings,
    writable: bool,
) -> Result<FileGrant, Error> {
    if !shell_holdings.directory {
        return Err(Error::NoSuchCapability(CapabilityKind::File));
    }
    let (side, directory, names) = designate(token, 0, shell_holdings, &Expansion::none())?;
    let name = names.only().ok_or(Error::FileNotNameable)?;
    Ok(FileGrant {
        side,
        directory,
        name: Name::new(name).ok_or(Error::FileNotNameable)?,
        writable,
    })
}

/// **Whether this program can be wired the way the line asks**: the operators' manifest check.
///
/// **Output**: a `Words` or `Silent` program has no bytes for `>` or `|` to substitute. **Input**:
/// a program that reads a stream and is handed none would block forever, and one that reads nothing
/// and is handed one would hold authority for no reason. A `2>` at a program declaring no second
/// stream is [`Error::NoDiagnosticStream`]. Returns where the second stream goes: none, the shell's printing, or a file.
fn check_streams(m: Manifest, streams: Streams) -> Result<line::Diagnostics, Error> {
    if !matches!(streams.sink, Sink::Report) && !m.output.is_byte_stream() {
        return Err(Error::NotAByteStream);
    }
    // A declared second stream exists whether or not the line mentions it; `2>` only decides where
    // it goes. That is the whole shape of the decision: the separation is the program's declaration
    // and the operator is a destination for something already separate.
    let diagnostics = match (m.output.diagnostics_slot(), streams.diagnostics) {
        (None, None) => line::Diagnostics::None,
        (None, Some(_)) => return Err(Error::NoDiagnosticStream),
        (Some(_), None) => line::Diagnostics::Printed,
        (Some(_), Some((g, mode))) => line::Diagnostics::File(g, mode),
    };
    match (m.input, streams.source) {
        (InputDeclaration::Required { .. }, Source::None) => Err(Error::InputRequired),
        (InputDeclaration::Forbidden, Source::None) => Ok(diagnostics),
        (InputDeclaration::Forbidden, _) => Err(Error::InputForbidden),
        (InputDeclaration::Required { .. }, _) => Ok(diagnostics),
    }
}

/// **Whether this shell can be at both ends of the chain it just planned.** `shell_feeds_head` is
/// true when the first stage's input comes from this process: a `<`, an input operand, or a
/// producing builtin at the head (`ls | wc`); when false, none of this applies.
///
/// A process has one wait point, so a shell feeding a chain cannot also receive from it. The line
/// runs if a stage declaring [`InputDeclaration::Required::writes_while_reading`] `false` absorbs
/// the stream first, or if its unredirected tail goes to the terminal sink; a `>` tail comes back here and is refused.
///
/// # Errors
///
/// [`Error::NoReaderStage`] when the shell feeds the head of a chain whose tail comes back to
/// it and no stage absorbs the stream first.
///
///
/// Name: provisional.
#[doc = include_str!("planning/check_chain_example.md")]
pub fn check_chain(shell_feeds_head: bool, plans: &[Option<Endowment>]) -> Result<(), Error> {
    if !shell_feeds_head {
        return Ok(());
    }
    let mut tail: Option<Endowment> = None;
    for e in plans.iter().flatten() {
        if !e.writes_while_reading {
            return Ok(());
        }
        tail = Some(*e);
    }
    match tail {
        // Nothing was spawned: the shell is the sole producer (a head builtin backed by a file) and
        // there is no second process to deadlock against.
        None => Ok(()),
        // The tail's output goes to the terminal's sink adapter, not back to this shell. This
        // trusts that `writes_while_reading` rides only on a byte-stream output and does not
        // re-check `e.manifest`'s output kind; no shipped manifest declares it.
        Some(e) if matches!(e.sink, Sink::Report) => Ok(()),
        Some(_) => Err(Error::NoReaderStage),
    }
}

/// **What one operand token designates**: the directory its leading path landed in, and the set of
/// names in that directory.
///
/// This is where "resolve at grant time" and "the expansion is the grant" meet, and both halves are
/// values rather than pointers. The leading path is walked here, once, against where the shell is
/// standing *now*; the final component is either the name typed or the set the shell expanded it
/// into. Nothing downstream re-resolves anything, so a `cd` after this line cannot change what an
/// already-planned grant means, and neither can a file appearing in the directory afterwards.
fn designate(
    token: &[u8],
    at: usize,
    shell_holdings: &ShellHoldings,
    expanded: &Expansion,
) -> Result<(navigation::GrantSide, navigation::DirectoryPath, NameSet), Error> {
    // Refuses a pattern anywhere but the last component before anything else looks at the token,
    // because `a*/b` is not a smaller question than `a*`, it is a different one.
    let magic = expansion::last_component_has_magic(token)?;
    let parsed = navigation::Path::parse(token).map_err(nav_refusal)?;
    let (lead, last) = parsed
        .split_last_component()
        .ok_or(Error::FileNotNameable)?;
    // The lead resolves exactly as `cd` resolves it ([`ShellHoldings::steps_after_start`]), and
    // [`ShellHoldings::serving_tree`] says which tree serves it. The start and the apply are spelled out
    // rather than through `resolve_steps` because this runs on the shell's planning path on a few
    // pages of stack, where one frame fewer is a margin a deep pattern grant needs.
    let mut start = navigation::DirectoryPath::root();
    let rest = shell_holdings.steps_after_start(parsed.is_from_root(), lead, &mut start);
    start.apply(rest).map_err(nav_refusal)?;
    let (side, directory) = shell_holdings.serving_tree(&start);

    let names = if magic {
        // The pattern's whole meaning is the set, so a planner with no set has nothing to grant and
        // must not fall back on the pattern's own text.
        let set = expanded.for_positional(at).ok_or(Error::Unexpanded)?;
        if set.is_empty() {
            return Err(Error::NoMatch);
        }
        set
    } else {
        // A name that was typed always designates itself. The expansion is not consulted, so a
        // caller cannot substitute a set for a literal and have the grant differ from the line.
        //
        // Its type bit reads as "not a directory" because nothing enumerated it. Only a set the shell expanded carries types it observed.
        NameSet::one(last, false).ok_or(Error::FileNotNameable)?
    };
    Ok((side, directory, names))
}

/// A navigation refusal, in the vocabulary the prompt prints for a *grant*.
///
/// Every navigation refusal is a fact about the token's shape. A leading `/` roots in the holder's
/// own namespace (`navigation::Path::is_from_root`), so no path is refused for being absolute.
pub(crate) fn nav_refusal(cause: navigation::PathError) -> Error {
    Error::PathNotNameable(cause)
}

/// Which refusal to print for a token no declared slot can hold.
///
/// The manifest decides that the token is unplaceable; the token's *shape* only decides which true
/// sentence reads closest to what the user meant. An integer at a program that takes no integer is
/// "takes no argument"; a name at a program that takes no file is "takes no file"; anything else is
/// the generic unexpected-argument line.
fn unplaceable(tok: &[u8], m: Manifest) -> Error {
    let numeric = parse_u64(tok).is_some();
    if numeric && matches!(m.program_argument, ProgramArgumentDeclaration::Forbidden) {
        Error::ProgramArgumentForbidden
    } else if !numeric
        && matches!(m.file, FileGrantDeclaration::Forbidden)
        && matches!(m.directory, DirectoryGrantDeclaration::Forbidden)
    {
        // Only when the program can be handed **neither** a file nor a directory does "takes no
        // file" read true. A second name at `rm` is a name it has nowhere to put, which is the
        // generic line: one operand is what a manifest granting one directory can express.
        Error::FileForbidden
    } else {
        Error::Unexpected
    }
}

#[cfg(test)]
mod tests;
