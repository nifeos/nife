//! **Why an invocation was refused**: `Error`, the fixed sentence each variant prints, and
//! `CapabilityKind`.
//! The crate root re-exports every public item.
//!
//! Name: provisional (milestone 842 (the grant-plan crate root is split along its seams), 2026-10-11), as are its sibling modules' names.

/// Why an invocation was refused, decided at the prompt before any spawn. Each variant maps to one
/// legible line; [`Error::message`] is the fixed half, host-tested so the wording cannot drift.
/// The name is provisional.
///
/// Name: provisional.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
#[non_exhaustive]
pub enum Error {
    /// The named program does not exist. Also where a mistyped builtin lands, since with the `run`
    /// verb gone the first word is either a builtin or a program name.
    NoSuchProgram,
    /// The command designated a resource this shell holds no capability for: a file named at a
    /// program that takes one, in a shell that was never granted a directory to narrow. This is the
    /// refusal the capability model is about: not "permission denied" but "there is nothing you hold
    /// that could grant this."
    NoSuchCapability(CapabilityKind),
    /// The program takes no file, but a token was left over that nothing else could be. The same
    /// inversion applies here: a name the program has no use for is authority the user
    /// did not mean to move, so it is refused rather than granted-and-ignored:
    /// a program that takes one integer, run as `demo 5 extra`, stops here because its manifest
    /// says `FileGrantDeclaration::Forbidden`.
    FileForbidden,
    /// The program is endowed a file and the command named none. Naming it on the line is the only
    /// way it can get one, so this is caught at the prompt rather than as an empty slot at runtime.
    FileRequired,
    /// The program is endowed a **directory** and the command named nothing in one. `rm` with no
    /// operand is this: there is no default, because a default would be a grant nobody typed.
    ///
    /// Name: ratified 2026-11-20 (UTC).
    DirectoryRequired,
    /// A short option this program does not declare. Refused at the prompt rather than handed over
    /// for the program to ignore, and it is the same rule as an unplaceable token: **the line means
    /// exactly what it says or it does not run.** It matters more than it looks here, because an
    /// option can widen a grant (`rm -r`), so a shell that silently dropped one would be a shell
    /// whose printed preview and actual transfer could disagree.
    NoSuchOption,
    /// The named file is not something a grant can carry: a path that designates a directory
    /// rather than a file (`..`, `/`), or a name a grant cannot hold. A path the shell cannot walk,
    /// a component too long to be a name among them, is [`Error::PathNotNameable`].
    FileNotNameable,
    /// **A path the shell cannot walk**, with the cause, which [`core::error::Error::source`]
    /// answers: a component that is not a name, too deep, too long, or `..` above the root.
    /// Provisional name.
    PathNotNameable(crate::navigation::PathError),
    /// The program takes no memory grant, but `--mem` was given.
    ///
    /// Name: ratified 2026-10-18 (calef: "Approve the family").
    MemoryGrantForbidden,
    /// The program requires a memory grant, but none was given.
    ///
    /// Name: ratified 2026-10-18 (calef: "Approve the family").
    MemoryGrantRequired,
    /// `--mem N` was outside the program's declared range.
    ///
    /// Name: ratified 2026-10-18 (calef: "Approve the family").
    #[non_exhaustive]
    MemoryGrantOutOfRange {
        /// The fewest pages the program accepts.
        minimum: u64,
        /// The most pages the program accepts.
        maximum: u64,
    },
    /// The program requires an integer argument, but none was given.
    ///
    /// Name: ratified 2026-10-18 (calef: "Approve the family").
    ProgramArgumentRequired,
    /// The program takes no argument, but one was given.
    ///
    /// Name: ratified 2026-10-18 (calef: "Approve the family").
    ProgramArgumentForbidden,
    /// **A pattern matched no name here.** zsh's default rather than
    /// bash's pass-the-pattern-through, and the model forces it: the expansion *is* the grant, so an
    /// empty expansion is an empty grant and running the command would be running it with an
    /// authority nobody named. See [`expansion::Expander::finish`](crate::expansion::Expander::finish).
    NoMatch,
    /// **A pattern matched more names than one grant can carry.** Unix's `ARG_MAX` with a more
    /// honest cause: not a buffer that ran out but a capability the child could neither hold nor be
    /// shown. Loud at the prompt with nothing spawned, because a glob that quietly granted a prefix
    /// of what it matched is the worst outcome this mechanism has.
    TooManyNames,
    /// A name a pattern matched cannot travel in a grant (longer than
    /// [`expansion::MAXIMUM_NAME_BYTES`](crate::expansion::MAXIMUM_NAME_BYTES)). Refused whole rather than dropped
    /// from the set, for [`Error::TooManyNames`]'s reason.
    MatchNotNameable,
    /// A pattern somewhere other than a token's **last** component (`*/report.txt`). Selecting
    /// directories to walk is an authority question, not a matching one, so it is not something a
    /// string matcher gets to answer.
    PatternInPath,
    /// A pattern reached the grant planner with no expansion behind it. It is a fact about the
    /// shell rather than about the line: expanding needs `ENUMERATE` on the directory, and a shell
    /// that holds none cannot say what the pattern designates. Never a silent grant of a name with a
    /// `*` in it, which is a name no directory here has.
    Unexpanded,
    /// A pattern matched more than one name at a program that is granted exactly one **file**. The
    /// count is the designation, so this is a fact about the line rather than a policy.
    AmbiguousFile,
    // ---- The pipeline and redirection operators. Every one of these is decided before anything is spawned,
    // which matters more here than elsewhere: a pipeline that half-starts leaves a process blocked
    // on a channel nobody will ever write to.
    /// **`>` or `<` with nothing after it.** A redirection is a designation, and there is nothing
    /// designated.
    #[non_exhaustive]
    NoRedirectTarget {
        /// Where the refusal stands: a byte offset into the bytes the refusing function read.
        offset: usize,
    },
    /// **One stage, two destinations** (`date > a > b`), or two inputs. Neither "the last wins" nor
    /// "the first wins" is a rule anybody should have to remember.
    #[non_exhaustive]
    RedirectRepeated {
        /// Where the refusal stands: a byte offset into the bytes the refusing function read.
        offset: usize,
    },
    /// **A redirection somewhere a pipeline already answers the question.** `a > f | b` says where
    /// `a`'s bytes go and then pipes them somewhere else. Refused rather than resolved by
    /// precedence.
    #[non_exhaustive]
    RedirectMidPipeline {
        /// Where the refusal stands: a byte offset into the bytes the refusing function read.
        offset: usize,
    },
    /// **A word after a redirection's name** (`< f wc`). The spelling this shell takes is `wc < f`.
    /// Refusing the other order is what keeps a stage's text a slice of the
    /// line, and `grant_plan` has no allocator.
    #[non_exhaustive]
    WordAfterRedirect {
        /// Where the refusal stands: a byte offset into the bytes the refusing function read.
        offset: usize,
    },
    /// **A pipeline stage with no command in it** (`| wc`, `a |`).
    ///
    /// **`a || b` is not this**: `||` is a connector, and the shell splits on it before [`line::split`](crate::line::split) ever sees the line, so that spelling is two
    /// commands rather than a pipeline with a hole in it. A `||` still reaches this function in a
    /// direct call, which is why the sequence splitter has to run first rather than merely usually
    /// running first.
    #[non_exhaustive]
    EmptyStage {
        /// Where the refusal stands: a byte offset into the bytes the refusing function read.
        offset: usize,
    },
    /// **More stages than one line may carry**
    /// ([`line::MAXIMUM_STAGES`](crate::line::MAXIMUM_STAGES)). A ceiling on processes and
    /// endpoints, not on a buffer.
    #[non_exhaustive]
    TooManyStages {
        /// Where the refusal stands: a byte offset into the bytes the refusing function read.
        offset: usize,
    },
    /// **A pattern where a redirection's name goes.** A redirection designates one destination and
    /// a pattern designates a set, so even a pattern that matched exactly one name would make what
    /// the line writes to depend on what is in the directory.
    #[non_exhaustive]
    PatternInRedirect {
        /// Where the refusal stands: a byte offset into the bytes the refusing function read.
        offset: usize,
    },
    /// **This program's output is not a byte stream**, so there is nothing for `>` or `|` to
    /// substitute. See [`OutputDeclaration`](crate::OutputDeclaration): a program that
    /// declares `OutputDeclaration::Words` answers with a number in a register, and a file sink
    /// handed that word would write nothing legible into the file.
    NotAByteStream,
    /// **This program declares no second output stream**, and the line put a `2>` on it. The
    /// truthful refusal: `2>` binds to something the manifest offers,
    /// and a program whose diagnostics ride its one output in-band has nothing for it to bind to.
    /// It is not "you may not do that"; it is "there is no second stream here to name", which is
    /// [`NoSuchProgram`](Error::NoSuchProgram)'s shape applied to a stream.
    NoDiagnosticStream,
    /// **This program reads no input**, and the line gave it one. Authority that moved for no
    /// reason, refused for the same reason an unplaceable token is.
    InputForbidden,
    /// **This program reads an input stream and the line gave it none.** `wc` on its own would
    /// block on a receive forever; the manifest says so, so the prompt can. **The refusal Unix
    /// cannot produce**, because there fd 0 always exists.
    InputRequired,
    /// **This shell would be both the writer and the reader of the line, and it can only wait on
    /// one thing.** Every stage declares that it writes while it reads
    /// ([`InputDeclaration::Required::writes_while_reading`](crate::InputDeclaration::Required::writes_while_reading)), so nothing in the chain absorbs the stream,
    /// and the shell's feed would block against a stage that is blocked writing back.
    ///
    /// It is a fact about **this shell** rather than about the program, which is why the fix is to
    /// put a reader after it (`| wc`) rather than to change anything the program does. See
    /// [`check_chain`](crate::check_chain): with no select, no poll and no timed receive, one wait
    /// point per process is the whole of the reason.
    ///
    /// Name: ratified 2026-11-20 (UTC).
    NoReaderStage,
    /// **A builtin in a pipeline stage that the shell cannot supply.** `cd | wc` is the shape: a
    /// builtin rebinds what the shell holds and produces no stream. The producing builtins (`echo`,
    /// `ls`, `pwd`) are not this, because the shell writes their bytes into the pipe itself.
    NotAPipelineStage,
    /// A token no slot in the manifest can hold, and that no other refusal reads truer for: a
    /// second integer at a program that takes one, a flag that is not `--mem`, a name past the one
    /// file a program is granted. Refused rather than ignored, so authority the user thought they
    /// were granting never silently evaporates.
    Unexpected,
    // ---- Quoting and sequencing. Both are facts about the *line*, decided before
    // any manifest is consulted, which is why they sit at the end rather than beside the grant
    // refusals above.
    /// **A quote that never closes** (`wc 'my notes.txt`). The line is refused whole rather than
    /// run to the last complete word, because a line missing its end designates something nobody
    /// typed. See [`word`](crate::word).
    #[non_exhaustive]
    UnclosedQuote {
        /// Where the refusal stands: a byte offset into the bytes the refusing function read.
        offset: usize,
    },
    /// **A quote that wraps part of a word** (`a"b"`, `'it''s'`). Every token here is a slice of
    /// the line you typed, so two quoted pieces cannot be joined into one word; the alternative is
    /// a byte buffer, and `grant_plan` has no allocator. Refused rather than misread, because both
    /// readings (join them, or take the quotes literally) would be silently wrong. See [`word`](crate::word).
    #[non_exhaustive]
    PartlyQuoted {
        /// Where the refusal stands: a byte offset into the bytes the refusing function read.
        offset: usize,
    },
    /// **A connector with nothing on one side of it** (`&& date`, `date &&`). The mirror of
    /// [`EmptyStage`](Error::EmptyStage) one level out: `&&` asks about a command that ran, and
    /// there is no command.
    EmptySegment,
    /// **More commands on one line than the shell will sequence.** A ceiling like
    /// [`TooManyStages`](Error::TooManyStages), and a line that wants more is better written as
    /// several lines than silently truncated.
    TooManySegments,
    // ---- The words of a program that hears them.
    /// **A pattern on the line of a program that hears words** (`rg foo *.rs`). A pattern elsewhere
    /// designates the names it matched, and that is a grant; here the words carry no authority, so
    /// expanding one would hand over names without handing over anything they name. Refused rather
    /// than passed through literally, because every other shell a person has used would have
    /// expanded it, and a program searching a file called `*.rs` is a silent misreading. Quoting
    /// the word passes it as it is.
    ///
    /// Name: provisional.
    PatternInArguments,
    /// **The words do not fit on one argument page** (`moho_abi::program_argument::MAXIMUM_RECORDS_BYTES`, 4,080 bytes
    /// with a four-byte length per word). Refused whole rather than truncated, for
    /// [`Error::TooManyNames`]'s reason.
    ///
    /// Name: provisional.
    ArgumentsTooLong,
    // ---- The scoped block and isolation, a subshell without `fork`. Spellings provisional.
    /// **A scoped block that is not `scope { commands }`**: no braces, a brace that never closes,
    /// or text after the closing brace. A block is one command, so what follows it on the line has
    /// to be a connector, and a `|` after one is refused rather than guessed at.
    ///
    /// Name: provisional.
    ScopeMalformed,
    /// **Scoped blocks nested past `swish::scope::MAXIMUM_DEPTH`**, each
    /// level costing a frame on the few pages of stack this shell has.
    ///
    /// Name: provisional.
    ScopeTooDeep,
    /// **A change the block could not put back**: it would start, stop, wait for or resume a
    /// background job, and the shell holds those jobs as capabilities (a region and a thread) that
    /// leaving the block cannot return. Decided before anything in the block runs, and the message
    /// names the isolation form.
    ///
    /// Name: provisional.
    ScopeCannotRestore,
    /// **`( ... )`**, which has no Unix meaning here: the language has one way to do each job, its
    /// two jobs have a form each, and the message points at both.
    ///
    /// Name: provisional.
    GroupingParentheses,
    /// **A `swish -c` line that does not name one command line**: no `-c`, or no word after it,
    /// or a `--pass` that is not between `-c` and the line, has no list, or has a list with an
    /// empty item. The names themselves are the caller's to check: a `--pass` list that names
    /// nothing passable (an unknown name, or an owner-only part) is this refusal too.
    ///
    /// Name: provisional.
    IsolateMalformed,
    /// **A `swish -c` line with more than one word after `-c`.** The child runs one command line,
    /// so the words must be quoted into one.
    ///
    /// Name: provisional.
    IsolateNotOneWord,
}

/// The kind of capability a command designated but the shell cannot back. There is one kind; the
/// enum exists so device and endpoint grants slot in without changing the refusal's shape.
///
/// Name: recorded (design/naming/acronyms-and-abbreviations.md). `CapKind` until 2026-10-11 (UTC),
/// renamed by #1913 under calef's ruling of 2026-10-06 that capability is not abbreviated as cap.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
#[non_exhaustive]
pub enum CapabilityKind {
    /// A file or directory, designated by naming it.
    File,
}

impl Error {
    /// The fixed, program-independent half of the refusal line. The shell prefixes the program
    /// name or the offending token where a variant needs it. The strings are the deliverable's
    /// voice: a refusal that reads like the capability model, not like errno.
    ///
    /// Name: provisional.
    pub fn message(self) -> &'static str {
        match self {
            // The hint is not decoration. With `run` gone, a mistyped builtin and a mistyped
            // program name arrive at the same refusal, so this line has to be able to point at
            // both halves of what the prompt understands.
            Error::NoSuchProgram => "no such program (try 'help' for the builtins)",
            Error::NoSuchCapability(CapabilityKind::File) => {
                "you hold no such capability: this shell was granted no directory to narrow"
            }
            // "drop the name", in the same voice as "drop the --mem": the token would have been a
            // file, and this program is declared to take none.
            Error::FileForbidden => "takes no file; drop the name",
            Error::FileRequired => "is granted one file; name it on the line",
            Error::DirectoryRequired => "is granted the directory holding what you name; name it",
            Error::NoSuchOption => "no such option (this shell will not pass one along unread)",
            Error::FileNotNameable => {
                "that is not a name this shell can grant: at most 252 bytes a name, 8 deep, 512 bytes a path"
            }
            // Each of these says what the *pattern* designates, because that is the grant. None of
            // them can be phrased as a permission, and none should be: nothing was denied, the
            // command either named something grantable or it did not.
            Error::NoMatch => "no name here matches that pattern, so there is nothing to grant",
            Error::TooManyNames => {
                "that pattern matched more names than one grant can carry (at most 8, 512 bytes of name)"
            }
            Error::MatchNotNameable => {
                "a name it matched cannot travel in a grant: at most 252 bytes"
            }
            Error::PatternInPath => {
                "a pattern names files, not directories to walk: only the last component may be one"
            }
            Error::Unexpanded => {
                "there is nothing here to expand that pattern against: this shell holds no directory"
            }
            Error::AmbiguousFile => {
                "is granted one file, and that pattern matched more than one name"
            }
            Error::PathNotNameable(_) => "that is not a path this shell can walk",
            Error::MemoryGrantForbidden => "takes no memory grant; drop the --mem",
            Error::MemoryGrantRequired => "needs a memory grant; add --mem <pages>",
            Error::MemoryGrantOutOfRange { .. } => "memory grant is out of the range it declares",
            Error::ProgramArgumentRequired => "needs an integer argument",
            Error::ProgramArgumentForbidden => "takes no argument",
            Error::Unexpected => {
                "unexpected argument (this shell will not grant what it cannot place)"
            }
            // The operators' refusals. Each says what the line designates rather than what was
            // denied, in the same voice as the grant refusals above: nothing here consults a
            // permission, and a pipeline that could not be built is a line that did not name one.
            Error::NoRedirectTarget { .. } => "a redirection names a file; this one names nothing",
            Error::RedirectRepeated { .. } => {
                "one output and one input to a stage: this line names two of one of them"
            }
            Error::RedirectMidPipeline { .. } => {
                "the pipeline already says where that goes: only the first stage takes input and \
                 only the last is redirected"
            }
            Error::WordAfterRedirect { .. } => {
                "the redirection goes last: write 'wc < report.txt', not '< report.txt wc'"
            }
            Error::EmptyStage { .. } => "a pipeline stage with no command in it",
            Error::TooManyStages { .. } => "that is more stages than one line carries (at most 4)",
            Error::PatternInRedirect { .. } => {
                "a redirection names one file, and a pattern designates a set"
            }
            Error::NotAByteStream => {
                "does not write a byte stream, so there is nothing for > or | to redirect"
            }
            Error::NoDiagnosticStream => {
                "declares no second output, so there is nothing for 2> to name (its diagnostics \
                 ride its output)"
            }
            Error::InputForbidden => "reads no input; there is no slot for those bytes to go in",
            Error::InputRequired => {
                "reads an input stream: name a file, redirect with '<', or pipe into it"
            }
            Error::NotAPipelineStage => {
                "is a builtin that produces no stream, so it cannot be a stage of a pipeline"
            }
            // Phrased about the line rather than about the program, because it is true of neither
            // one alone: the program is fine and the shell is fine, and what cannot be done is this
            // shell feeding it and reading it at the same time.
            Error::NoReaderStage => {
                "writes while it reads, and this shell can only wait on one thing at a time: give \
                 it a reader that is not this shell, as in '| wc'"
            }
            // Quoting and sequencing. Each names what the line is missing rather than what it did wrong,
            // and the quoting pair say *why* the shape is the shape: a token here is a slice of
            // what you typed, so there is nothing to join pieces into.
            Error::UnclosedQuote { .. } => {
                "a quote here is never closed, so the line ends mid-name"
            }
            Error::PartlyQuoted { .. } => {
                "quote a whole word: this shell hands a name over as the bytes you typed, so it \
                 cannot join pieces of one"
            }
            Error::EmptySegment => "a connector with no command on one side of it",
            Error::TooManySegments => "that is more commands than one line sequences (at most 8)",
            Error::PatternInArguments => {
                "its words are not expanded, so a pattern would reach it as it is: quote it to mean that"
            }
            Error::ArgumentsTooLong => {
                "those words do not fit on its argument page (4,080 bytes, four more for each word)"
            }
            // The scoped block's, in `ScopedBlock::message`.
            Error::ScopeMalformed => ScopedBlock::Malformed.message(),
            Error::ScopeTooDeep => ScopedBlock::TooDeep.message(),
            Error::ScopeCannotRestore => ScopedBlock::CannotRestore.message(),
            Error::IsolateMalformed => ScopedBlock::IsolateMalformed.message(),
            Error::IsolateNotOneWord => ScopedBlock::IsolateNotOneWord.message(),
            Error::GroupingParentheses => ScopedBlock::GroupingParentheses.message(),
        }
    }
}

/// Prints [`Error::message`]. A program name or token the shell prefixes is the shell's to add.
impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.message())
    }
}

/// [`Error::PathNotNameable`] answers its path refusal from `source`; every other refusal has
/// no cause beneath it.
impl core::error::Error for Error {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Error::PathNotNameable(cause) => Some(cause),
            _ => None,
        }
    }
}

impl Error {
    /// The same refusal with its offset moved on by `by`, for a refusal read from a token that
    /// starts `by` bytes into the bytes the caller was given. A refusal with no offset is unchanged.
    ///
    /// A caller that reads a word out of a longer line uses it to report the offset in that line.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by lane/return-boot-ladder-grant-plan-fixture.
    pub fn shifted(self, by: usize) -> Self {
        match self {
            Error::UnclosedQuote { offset } => Error::UnclosedQuote {
                offset: offset + by,
            },
            Error::PartlyQuoted { offset } => Error::PartlyQuoted {
                offset: offset + by,
            },
            other => other,
        }
    }
}

/// The scoped block's refusals, apart from the rest of [`Error`] so that [`ScopedBlock::message`]
/// lists exactly these cases and the compiler proves it does.
#[derive(Clone, Copy)]
enum ScopedBlock {
    Malformed,
    TooDeep,
    CannotRestore,
    IsolateMalformed,
    IsolateNotOneWord,
    GroupingParentheses,
}

impl ScopedBlock {
    /// Each line says which form to reach for, because the refusal is the whole documentation of a
    /// spelling that ships provisional.
    fn message(self) -> &'static str {
        match self {
            ScopedBlock::Malformed => {
                "a scoped block is 'scope { commands }' with nothing after the closing brace on \
                 its command: join what follows with ;, && or ||"
            }
            ScopedBlock::TooDeep => "scoped blocks nest at most 3 deep",
            ScopedBlock::CannotRestore => {
                "a scoped block cannot put back a background job it would start, stop, wait for \
                 or resume: use 'swish -c' for an isolated child, which has no state to put back"
            }
            ScopedBlock::IsolateMalformed => {
                "an isolated child runs one command line: 'swish -c ''<commands>''', and '--pass' \
                 before it names what the child is passed: clock, domain, configuration, entropy, \
                 network, job_budget, reboot or sync"
            }
            ScopedBlock::IsolateNotOneWord => {
                "'swish -c' takes one word, the whole command line: quote what the child runs"
            }
            ScopedBlock::GroupingParentheses => {
                "( ) groups nothing in this shell: use 'scope { commands }' to keep the directory \
                 and names it changes, or 'swish -c' for an isolated child"
            }
        }
    }
}

#[cfg(test)]
mod tests;
