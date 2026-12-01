//! **What a parsed line is, and what a grant holds**: `CommandLine`, `Endowment`, the file and
//! directory grants, `rm`'s option bits, and the shell's `ShellHoldings`. `ParsedInvocation` is in `parsing`,
//! beside the one function that builds it. The crate root re-exports every public item.
//!
//! Name: provisional (milestone 842 (the grant-plan crate root is split along its seams), 2026-10-11), as are its sibling modules' names.

use crate::expansion::{Name, NameSet};
use crate::{Manifest, ParsedInvocation, line, navigation};

/// A parsed command line. The shell dispatches on this; only [`CommandLine::Run`] carries a grant
/// expression that must be planned against a manifest.
///
/// A builtin's variant spells out what the builtin does where its typed word abbreviates it
/// (`cd` is [`ChangeDirectory`](CommandLine::ChangeDirectory), `fg` is
/// [`Foreground`](CommandLine::Foreground)) and is the typed word otherwise. The variant names
/// are provisional.
///
/// Name: ratified 2026-11-20 (UTC).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
#[non_exhaustive]
pub enum CommandLine<'a> {
    /// An empty line. Reprompt.
    Empty,
    /// `help`.
    Help,
    /// `echo <text>`: print the rest of the line verbatim.
    Echo(&'a [u8]),
    /// `caps`: print this shell's own endowment. `caps <command>` (a tail) previews what that
    /// command would grant; the tail is carried for the shell to re-parse. The tail is the command
    /// you would have typed, unprefixed, which is the whole point of the spelling: what you inspect
    /// and what you run cannot drift apart.
    ///
    /// Name: ratified 2026-11-20 (UTC).
    Capabilities(&'a [u8]),
    /// `time <command>`: run that command exactly as typed and say how long it took.
    ///
    /// A prefix word, carrying a whole command line for [`Capabilities`](CommandLine::Capabilities)'s reason: `time
    /// date | wc` times the pipeline, so the tail keeps its operators and the shell re-dispatches
    /// it as it would untimed. It grants nothing: the shell times the tail with its own clock, so a
    /// child holding no clock can be timed.
    Time(&'a [u8]),
    /// `xargs <command>`: run that command once per **batch** of what its pattern matched, so a
    /// grant too large to hand over in one goes over in several.
    ///
    /// A prefix word that grants nothing, as [`CommandLine::Time`] is. A batching program would have to
    /// hold the whole directory, since nothing carries the union of the batches, and a name in a
    /// pipe is text that grants a program nothing.
    ///
    /// Name: provisional.
    Xargs(&'a [u8]),
    /// `scope { commands }`: **run a group of commands, then put back what they changed in this
    /// shell's own state**, a subshell without `fork`: the working directory and the names `bind`
    /// filed, and the variables and options when this shell has them. The tail is the whole
    /// `{ ... }`, carried unsplit for [`Capabilities`](CommandLine::Capabilities)'s reason, for the
    /// shell to read. It touches no capability, so what a command did to the world
    /// (a file made, a program run) stays done.
    ///
    /// Name: ratified 2026-11-20 (UTC).
    Scope(&'a [u8]),
    /// `cd [path]`: rebind the shell's position inside the directory capability it already holds.
    /// **A builtin, in the same category as `caps`**: it spawns nothing, grants nothing, and confers
    /// no new authority, because a working directory *is* a capability the shell holds used as the
    /// default base for resolving names (see [`navigation`]).
    ///
    /// An empty operand means **your root**. There is no `HOME` here, and the root of your namespace
    /// is the one distinguished place you have: it is exactly what you were granted.
    ChangeDirectory(&'a [u8]),
    /// `pwd`: print where you are, **relative to your root** ([`navigation::DirectoryPath::render`]). Naming anything
    /// above it would imply a namespace that does not exist.
    PrintWorkingDirectory,
    /// `ls [path]`: enumerate a directory you can reach, the cwd by default. A builtin rather than a
    /// program, which retires the worry that a listing program would be over-granted: it would have
    /// to hold the power to read everything it lists.
    List(&'a [u8]),
    /// `mkdir <path>`: make a directory and, in the same verb, obtain a capability to it
    /// (`file_system_contract::file_system::MKDIR` is descend-with-creation). Needs `CREATE` **and** `DESCEND`.
    MakeDirectory(&'a [u8]),
    /// `touch <path>` or `touch -t <RFC-3339-instant> <path>`: create an empty file if the name is
    /// not there (a no-op if it already is), then set its modification time to now, or with `-t` to
    /// a caller-chosen instant. The two forms need two rights, because the second is the ability
    /// to *lie about history*.
    ///
    /// A builtin in [`MakeDirectory`](CommandLine::MakeDirectory)'s category: both forms take only the shell's own
    /// directory capability (`directory::rights::WRITE`, and `directory::rights::SET_MODIFICATION_TIME_AT` for `-t`). [`TouchOperands::at`]
    /// carries the `-t` text unparsed; the shell reads it where it makes the grant.
    Touch(TouchOperands<'a>),
    /// `bind <target> <name>`: name a position this shell already reached some other way, so
    /// `/<name>/...` reaches it too ([`navigation::Bindings`]). A builtin in [`MakeDirectory`](CommandLine::MakeDirectory)'s
    /// category: it mints no capability and spawns nothing.
    ///
    /// `target` is resolved at bind time against wherever this shell stands, as any operand is;
    /// `name` is the single component the entry is filed under. Neither is tokenized further, as
    /// [`CommandLine::ChangeDirectory`]'s and [`CommandLine::MakeDirectory`]'s one path operand is not.
    Bind(&'a [u8], &'a [u8]),
    /// `apropos <term>`: **name the installed pages that mention a word**. The operand is one word, folded the way the host builder
    /// folded the text it indexed.
    ///
    /// A builtin in [`List`](CommandLine::List)'s category: search is enumeration the shell already holds,
    /// and a searching program would need the whole documentation store. It yields names, never
    /// capabilities, so a grant happens only when a person types a result at a program.
    Apropos(&'a [u8]),
    /// `vouch <path>`: **the owner vouches for a file's bytes** at the owner's console, so they run
    /// vouched, recorded under the path's last component. The shell sends it as an activation
    /// request on the endpoint that starts programs, and an installer's endpoint refuses that
    /// request, so a vouch stays the owner's console's. The tail is classified by
    /// [`vouch_operand`](crate::vouch_operand).
    /// A builtin because it names no package: the bytes are what is vouched.
    ///
    /// Name: provisional.
    Vouch(&'a [u8]),
    /// `user suspend <name>` and `user resume <name>`: **the owner suspends or resumes an identity**
    /// by editing the suspended list at the root of this shell's directory. The tail is classified by
    /// [`user_verb`](crate::user_verb). A builtin because that file is the owner's authority only
    /// when this shell is the owner's console; a confined shell's root is its own subtree, where a
    /// `suspended` file is one nothing reads.
    User(&'a [u8]),
    /// `jobs`: **list the background jobs this shell holds**. A builtin in `caps`'s category: a
    /// job is the capabilities the shell holds for it, so listing jobs is the shell reading its own
    /// holdings.
    ///
    /// Name: provisional.
    Jobs,
    /// `wait [%N]`: **block until a background job finishes**, every job when no operand names
    /// one. The tail is classified by [`job_operand`](crate::job_operand).
    ///
    /// Name: provisional.
    Wait(&'a [u8]),
    /// `kill [-9] %N`: **ask a background job to stop, or with `-9` tear it down.** The two tiers
    /// are the interrupt escalation's: the cooperative flag on the job's shared frame, and
    /// `DESTROY` of the region the shell built it from. The tail is classified by
    /// [`kill_operands`](crate::kill_operands).
    ///
    /// Name: provisional.
    Kill(&'a [u8]),
    /// `fg [%N]`: **watch a background job in the foreground**, the most recent when no operand
    /// names one, under the same `^C` escalation a job started in the foreground gets. Nothing is
    /// revoked or granted: no job holds terminal input, so foreground means the shell is watching.
    ///
    /// Name: ratified 2026-11-20 (UTC).
    Foreground(&'a [u8]),
    /// `bg [%N]`: **resume a job `^Z` stopped, without watching it**, the newest stopped job when
    /// no operand names one. The resume is `ThreadControlBlock::RESUME` on the thread control
    /// block the shell holds for a supervised job, which goes to the shell that asked for it.
    ///
    /// Name: ratified 2026-11-20 (UTC).
    Background(&'a [u8]),
    /// A program invocation: `<prog> [--mem N] [token ...]`. Named `Run` for the act of running a
    /// program, not for a verb on the line, since there is none. A first word that is not
    /// a builtin lands here even when no such program exists, and the shell's planner answers
    /// [`Error::NoSuchProgram`](crate::Error::NoSuchProgram), which is the "there is nothing there to name" shape of
    /// no-ambient-authority applied to programs.
    Run(ParsedInvocation<'a>),
}

/// [`CommandLine::Touch`]'s operand: the name, and (with `-t`) the instant asserted for it.
///
/// `at` carries the `-t` token's bytes exactly as typed, unparsed: this crate classifies which
/// token is which, it does not know what an RFC (Request for Comments) 3339 instant is. `None` is bare `touch`, which
/// bumps `name`'s mtime to now with no assertion at all.
///
/// Name: ratified 2026-10-18 (calef: "Approve the family").
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
#[non_exhaustive]
pub struct TouchOperands<'a> {
    /// The `-t` operand's text, unparsed. `None` for bare `touch`.
    pub at: Option<&'a [u8]>,
    /// The name to create-if-absent and then touch.
    pub name: &'a [u8],
}

/// The most short-option letters one invocation may carry (`rm -rfv` is three). A ceiling rather
/// than a limit anybody meets, and past it the line is [`Error::Unexpected`](crate::Error::Unexpected) rather than quietly
/// short of an option the user typed.
///
/// Name: ratified 2026-10-18 (calef: "Yes").
pub const MAXIMUM_SHORT_OPTIONS: usize = 8;

/// What a valid `run` resolves to: exactly the authority to hand the child, and nothing else.
/// Reading this is reading the whole endowment: one literal tells you a process's authority.
///
/// **It borrows nothing from the command line**: a name a pattern produced comes out of a directory
/// listing rather than out of the line, so the grant owns it. With [`FileGrant::directory`] a
/// value, not a pointer at the shell, nothing after planning can change what an endowment means.
///
/// On a 64-bit target an `Endowment` is 4,344 bytes, with no heap behind it.
///
/// Name: ratified 2026-11-20 (UTC).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub struct Endowment {
    /// **The declared needs this endowment was planned against**: the manifest the caller passed,
    /// after any narrowing by the line's verb it did first. Everything below was decided from it,
    /// so a reader asks this, never a table of programs, what the child declared.
    ///
    /// Name: provisional, minted 2026-11-14 (UTC) by lane milestone/1094-grant-plan-split.
    pub manifest: Manifest,
    /// The integer argument to start it with (0 when the program takes none).
    pub program_argument: u64,
    /// Pages of untyped to split from the shell's own budget and grant (0 = none).
    pub memory_grant_pages: u64,
    /// The one file to narrow a directory capability down to, and the direction, or `None`.
    /// Delivered as an endpoint served by a file caretaker, so what the child ends up holding designates this name and nothing else.
    pub file: Option<FileGrant>,
    /// The one directory to narrow down to, and the **names** in it the program is to act on, or
    /// `None`. Delivered as an endpoint served by a caretaker, so what the child ends up holding
    /// reaches that directory and nothing above or beside it: a subtree caretaker for a set of
    /// one, a name-set caretaker for the set a pattern matched.
    pub directory: Option<DirectoryGrant>,
    /// **The short options that were on the line**, as a bitmask: bit `i` is set when the manifest's
    /// `short_options[i]` was typed. Numbered by position in the manifest rather than by letter, so nothing
    /// here has to know what any option means; the program and the manifest agree on the order, and
    /// a host test pins them (`grant_plan::rm_options`).
    ///
    /// Name: ratified 2026-10-18 (calef: "Yes").
    pub short_options: u64,
    /// **What goes in the child's output slot**: the shell's own result endpoint,
    /// the pipe to the next stage, or a file sink. Reading this line is reading everything `>` and
    /// `|` did, and it is one field because they are one mechanism.
    pub sink: line::Sink,
    /// **What goes in the child's input slot**: nothing, the pipe from the previous stage, or a
    /// file streamed out over the same contract. [`sink`](Endowment::sink)'s mirror.
    pub source: line::Source,
    /// **Where this program's declared second stream goes**, which is the whole of `2>`.
    /// [`line::Diagnostics::None`] for the programs that declare none, which is all of them but
    /// `date`; the shell mints and delegates a second endpoint only for the rest.
    pub diagnostics: line::Diagnostics,
    /// Grant the shared result endpoint.
    pub reports: bool,
    /// Wire the two-tier `^C` path for this job (mirrors the manifest). When true the shell mints
    /// the per-job interrupt channel and runs the escalation policy while the job is foreground.
    pub interruptible: bool,
    /// **Whether this stage may write before it has read to the end** (mirrors
    /// [`InputDeclaration::Required::writes_while_reading`](crate::InputDeclaration::Required::writes_while_reading); `false` for a program that reads nothing,
    /// which cannot be fed and so cannot be the thing that blocks).
    ///
    /// It is carried on the endowment rather than looked up from `prog.manifest()` because
    /// [`check_chain`](crate::check_chain) asks about a **whole planned line** and because [`plan_against_with_streams`](crate::plan_against_with_streams) can be
    /// given an explicit manifest. That is what keeps the check live, tested logic rather than a
    /// branch nothing reaches: no shipped program declares `true` yet, and the host tests plan one
    /// that does, exactly as `FileGrantDeclaration::Required` is exercised.
    pub writes_while_reading: bool,
}

/// One resolved per-file grant: the directory it was resolved against, the name the command
/// designated, and the direction the program's manifest declared. Those three are the whole
/// authority; `file_system_contract::grant` packs the name and the direction into the file caretaker's start
/// arguments, and the directory is which capability the caretaker is handed to narrow.
///
/// [`directory`](FileGrant::directory) is where [`plan_against`](crate::plan_against) resolved
/// the operand's leading path, held as a value, so a `cd` after planning cannot change what the
/// grant means and the child has no working directory to re-resolve against: the working
/// directory stops at the process boundary.
///
/// Name: ratified 2026-11-20 (UTC).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
#[non_exhaustive]
pub struct FileGrant {
    /// **Which of the shell's trees `directory` is in**: always [`navigation::GrantSide::Own`] for a
    /// shell holding one directory, and whichever tree the operand named for a shell holding two.
    /// A required field rather than a default, so nothing that builds a grant can forget that a
    /// position means nothing without the tree it is a position in.
    pub side: navigation::GrantSide,
    /// The directory the name was resolved in, relative to the root of [`FileGrant::side`]'s
    /// tree, fixed at plan time.
    pub directory: navigation::DirectoryPath,
    /// The final component. Always a single component: a path was resolved into `directory`, not passed
    /// on, because the filesystem contract takes one component per request and no server here walks a path.
    ///
    /// Owned rather than borrowed from the line, because a pattern that matched exactly one file is
    /// a legitimate way to designate one and that name came from a directory listing.
    pub name: Name,
    /// Whether the grant includes the right to write.
    pub writable: bool,
}

/// One resolved **directory** grant: the directory the child is handed a capability to, the
/// **set of names** in it the program was told to act on, and whether that capability must reach
/// below the directory or only name what is directly in it. These three are the whole authority,
/// which is what `caps rm -r logs` prints before anything happens.
///
/// It is [`FileGrant`]'s shape one rung up: the directory is fixed at plan time as a value. The
/// names are a set because `rm *.txt` designates many, and a directory capability attenuated to
/// a name set is the one answer that neither exhausts slots nor over-grants. A literal operand
/// is the set of one.
///
/// Name: ratified 2026-10-18 (calef: "Approve the family").
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
#[non_exhaustive]
pub struct DirectoryGrant {
    /// **Which of the shell's trees `directory` is in**, for [`FileGrant::side`]'s reason.
    pub side: navigation::GrantSide,
    /// The directory the capability designates, relative to the root of [`DirectoryGrant::side`]'s
    /// tree, fixed at plan time.
    pub directory: navigation::DirectoryPath,
    /// The names in it the program is to act on: exactly one for a literal operand, the matched set
    /// for a pattern. Each is a single component, for [`FileGrant`]'s reason: a path was resolved
    /// into `dir` rather than passed on.
    ///
    /// **Empty means the whole directory**, and only a program that hears words gets that: its
    /// line said `.` ([`expansion::Designation::is_here`](crate::expansion::Designation::is_here)). Every other grant carries at least one name.
    pub names: NameSet,
    /// The capability must reach **below** this directory (walk into it and list it), because the
    /// program was given the option its manifest declares for that. False means it may take names
    /// out of this one directory and cannot even see what is under it.
    pub subtree: bool,
}

/// **`rm`'s options**, by the bit they occupy in [`Endowment::short_options`], which is their position in
/// `rm`'s manifest. Named here so the shell, the program and the tests share one definition
/// rather than three copies of an ordering; `rm_options_are_numbered_by_their_position` pins them.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane milestone/1094-grant-plan-rulings-built, spelled out.
pub mod rm_options {
    /// `-r`: recurse. It is also `rm`'s `subtree_option`, so typing it visibly widens the grant.
    ///
    /// Name: provisional.
    pub const RECURSIVE: u64 = 1 << 0;
    /// `-f`: ignore a name that is not there, and do not let its absence change the exit status.
    /// It is **not** "ignore errors": a removal that fails for any other reason still reports.
    ///
    /// Name: provisional.
    pub const FORCE: u64 = 1 << 1;
    /// `-v`: say what was removed. It exists because the default says nothing.
    ///
    /// Name: provisional.
    pub const VERBOSE: u64 = 1 << 2;
}

/// **What the `rm` program reports**: lines of text on its report endpoint under the sink
/// contract, then its verdict on an endpoint of its own.
///
/// - A line is framed as std's stdout is: `w0` = the byte count (at most 16), the bytes
///   little-endian in `w1`|`w2`. Diagnostics always go out this way; `-v` adds one per name removed.
/// - The report stream ends with the sink contract's end of stream, `(end_of_stream(), 0, 0)`, whose two
///   words after the first are reserved and carry nothing.
/// - The verdict, once and after that end of stream, on [`rm_report::VERDICT_SLOT`]: `w0` = the exit status,
///   `w1` = how many names were removed, `w2` = 0. A `SEND` returns only once its message is
///   received, so by the time the verdict goes out every line and the end of stream are already
///   with the reader. A reader drains the report to its end and only then receives the verdict,
///   and a run whose report holds only the end of stream printed nothing.
/// - A spawner that wants no verdict leaves the slot empty. The `SEND` is then refused, and the
///   program exits as it would have anyway.
///
/// Name: provisional, minted 2026-11-22 (UTC) by lane 1090-finish-review. It sits beside
/// [`rm_options`], and outside the file protocol's crate, because it is one program's protocol.
pub mod rm_report {
    /// The slot `rm` sends its verdict on: after the directory at 0 and the report at 1. It is a
    /// separate endpoint, rather than words on the report stream, because the report is a byte sink
    /// that `wc` or a terminal may hold, and a verdict there would be a meaning those sinks cannot read.
    ///
    /// Name: ratified 2026-11-22.
    pub const VERDICT_SLOT: u64 = 2;

    /// The exit status of a run in which everything named was removed. `rm(1)`: "exits 0 if all
    /// of the named files or file hierarchies were removed".
    ///
    /// Name: provisional, minted 2026-11-22 (UTC) by lane 1090-finish-review, which moved it here
    /// unchanged from the file protocol's crate.
    pub const OK: u64 = 0;

    /// A non-zero exit status **is the errno of the first failure**, rather than a generic 1.
    ///
    /// `rm(1)` promises only "a value >0", so this is a choice, and it is the one that costs
    /// nothing and says more: a test that expected `EROFS` and got `ENOENT` has learned that the
    /// walk stopped somewhere else than it thought. The `file_system_contract::directory::explain`
    /// sentence for that number is what the program prints as its diagnostic, so the status word
    /// and the text a human reads come from the same decision.
    ///
    /// Name: provisional, minted 2026-11-22 (UTC) by lane 1090-finish-review, which moved it here
    /// unchanged from the file protocol's crate.
    pub const fn status(errno: i32) -> u64 {
        errno as u64
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// The exit status of a failed run is the errno of the first failure, and a clean run is 0.
        #[test]
        fn a_status_is_the_errno_and_success_is_zero() {
            assert_eq!(OK, 0);
            assert_eq!(status(2), 2);
            assert_eq!(status(30), 30);
        }
    }
}

/// **What the shell itself holds**, which is what decides whether a designation can be backed at all.
///
/// This is why it is a parameter rather than a constant. "You hold no such capability" must be a
/// statement about the shell's actual capability table, not a hardcoded era: the same command line is a
/// refusal in a shell that was granted no directory and a real grant in one that was, and neither
/// the parser nor the manifest can tell them apart.
///
/// On a 64-bit target a `ShellHoldings` is 3,312 bytes, with no heap behind it.
///
/// # Examples
///
/// ```
/// use grant_plan::ShellHoldings;
/// use grant_plan::navigation::PathError;
///
/// // A shell granted one directory, standing at its root.
/// let mut holdings = ShellHoldings::with_directory();
/// holdings.set_working_directory(holdings.resolve(b"logs/2026")?);
/// assert_eq!(holdings.working_directory().depth(), 2);
/// // `..` is path arithmetic from where the shell stands, and stops at its root.
/// assert_eq!(holdings.resolve(b"../..")?.depth(), 0);
/// assert_eq!(holdings.resolve(b"../../.."), Err(PathError::AtYourRoot));
/// # Ok::<(), PathError>(())
/// ```
///
/// Name: ratified 2026-11-20 (UTC).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub struct ShellHoldings {
    /// The shell holds a directory capability it can narrow into a per-file grant.
    pub(crate) directory: bool,
    /// **A second directory capability, mounted at a position in the first**. `None` for a one-grant shell, which
    /// resolves and prints exactly as it always has.
    pub(crate) mounted: Option<MountedTree>,
    /// **Where the shell stands, in the one tree it presents**: a path from its root, through a
    /// mount point when it stands in the second tree ([`ShellHoldings::serving_tree`] says which tree that
    /// is and where inside it). A working directory is a directory capability used as the default
    /// base for resolving names, so it belongs here beside the fact that there is one. Defaults to
    /// the root, which is also the only position a shell holding no directory can be in.
    pub(crate) working_directory: navigation::DirectoryPath,
    /// **Names this shell has bound to a position it already reached some other way**
    /// (`bind`; [`navigation::Bindings`]'s own doc has the full design). A bound position is a path in the one tree, like [`ShellHoldings::working_directory`], so a bind can
    /// point through a mount point with nothing special to say about it.
    pub(crate) binds: navigation::Bindings,
}

/// **A second tree, and where it is mounted in the first**.
///
/// The presentation is one tree with other trees mounted at names in it. The user sees one root; the second tree appears at a mount point, like a Unix mount or a
/// Plan 9 `bind`, and which capability serves a name is bookkeeping the shell keeps to itself. So
/// the whole of what this records is the mount point. Where the shell stands is a path in the one
/// tree ([`ShellHoldings::working_directory`]); which tree that is follows from whether the path runs through here.
///
/// Name: ratified 2026-10-18. The shape is provisional.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct MountedTree {
    mount: navigation::DirectoryPath,
}

impl MountedTree {
    /// A second tree mounted at `mount`. `None` at the root: the root is the first tree's, and a
    /// mount there would hide all of it.
    ///
    /// Name: provisional.
    pub fn mounted_at(mount: navigation::DirectoryPath) -> Option<Self> {
        (!mount.is_root()).then_some(MountedTree { mount })
    }

    /// Where the second tree is mounted, as a path in the one tree.
    ///
    /// Name: ratified 2026-11-20 (UTC).
    pub fn mount_point(&self) -> navigation::DirectoryPath {
        self.mount
    }
}

/// The constructors and the accessors are provisional names.
impl ShellHoldings {
    /// A shell that holds no directory, standing at the root, with nothing mounted or bound.
    ///
    /// Name: provisional.
    pub const fn new() -> Self {
        ShellHoldings {
            directory: false,
            mounted: None,
            working_directory: navigation::DirectoryPath::root(),
            binds: navigation::Bindings::none(),
        }
    }

    /// A shell granted one directory, standing at its root, with nothing mounted or bound.
    ///
    /// Name: provisional.
    pub const fn with_directory() -> Self {
        ShellHoldings {
            directory: true,
            ..ShellHoldings::new()
        }
    }

    /// Whether the shell holds a directory capability it can narrow into a per-file grant.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn holds_directory(&self) -> bool {
        self.directory
    }

    /// Record whether the shell holds a directory capability.
    ///
    /// Name: provisional.
    pub fn set_holds_directory(&mut self, holds: bool) {
        self.directory = holds;
    }

    /// The second tree, and where it is mounted, or `None` for a one-grant shell.
    ///
    /// Name: ratified 2026-10-18. The shape is provisional.
    #[must_use]
    pub const fn mounted(&self) -> Option<MountedTree> {
        self.mounted
    }

    /// Mount a second tree, or `None` to hold one tree only.
    ///
    /// Name: provisional.
    pub fn set_mounted(&mut self, mounted: Option<MountedTree>) {
        self.mounted = mounted;
    }

    /// Where the shell stands: a path from its root in the one tree it presents.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn working_directory(&self) -> navigation::DirectoryPath {
        self.working_directory
    }

    /// Move the shell to `position`, a path in the one tree it presents.
    ///
    /// Name: provisional.
    pub fn set_working_directory(&mut self, position: navigation::DirectoryPath) {
        self.working_directory = position;
    }

    /// The names this shell has bound.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn binds(&self) -> &navigation::Bindings {
        &self.binds
    }

    /// The names this shell has bound, to add or remove one.
    ///
    /// Name: provisional.
    pub fn binds_mut(&mut self) -> &mut navigation::Bindings {
        &mut self.binds
    }

    /// **Where `token` lands, without moving**: a path in the one tree this shell presents.
    /// [`ShellHoldings::serving_tree`] turns it into the tree that serves it and the position inside that
    /// tree.
    ///
    /// A relative token resolves from where the shell stands and an absolute one from the root, or
    /// from a bound position when its first component is a bound name. `..` is plain path
    /// arithmetic, so `..` from a mount point is its parent in the first tree, as a Unix mount is,
    /// and `..` at the root refuses as it always has.
    ///
    /// # Errors
    ///
    /// The refusals of [`navigation::Path::parse`] and of [`ShellHoldings::resolve_steps`].
    ///
    /// Name: provisional.
    pub fn resolve(
        &self,
        token: &[u8],
    ) -> Result<navigation::DirectoryPath, navigation::PathError> {
        let p = navigation::Path::parse(token)?;
        self.resolve_path(&p)
    }

    /// [`ShellHoldings::resolve`] for a token already parsed.
    ///
    /// # Errors
    ///
    /// The refusals of [`ShellHoldings::resolve_steps`].
    ///
    /// Name: provisional.
    pub fn resolve_path(
        &self,
        p: &navigation::Path<'_>,
    ) -> Result<navigation::DirectoryPath, navigation::PathError> {
        self.resolve_steps(p.is_from_root(), p.steps())
    }

    /// [`ShellHoldings::resolve`] for a bare step sequence and where it starts from, which is what a
    /// path's *lead* is (every step but the last).
    ///
    /// # Errors
    ///
    /// The refusals of [`navigation::DirectoryPath::apply`], for the steps after the start.
    ///
    /// Name: provisional.
    pub fn resolve_steps(
        &self,
        from_root: bool,
        steps: &[navigation::Step<'_>],
    ) -> Result<navigation::DirectoryPath, navigation::PathError> {
        let mut start = navigation::DirectoryPath::root();
        let rest = self.steps_after_start(from_root, steps, &mut start);
        start.apply(rest)?;
        Ok(start)
    }

    /// **Where a step sequence starts**, written into `start`, and the steps left to apply from
    /// there: where the shell stands for a relative sequence, a bound position with the bound
    /// name consumed for one whose first component is bound, and the root otherwise.
    ///
    /// **The position is an out-parameter rather than part of the result**, and that is a measured
    /// choice rather than a style: every caller is on a shell's walking or planning path, the shell
    /// runs a debug build on a few pages of stack, and returning a `DirectoryPath` by value puts nearly
    /// 2 KiB in this frame, enough to overflow the stack when a pattern grant runs deep.
    ///
    /// Name: ratified 2026-11-20 (UTC).
    pub fn steps_after_start<'s, 'p>(
        &self,
        from_root: bool,
        steps: &'s [navigation::Step<'p>],
        start: &mut navigation::DirectoryPath,
    ) -> &'s [navigation::Step<'p>] {
        if !from_root {
            *start = self.working_directory;
            return steps;
        }
        *start = navigation::DirectoryPath::root();
        if let Some((navigation::Step::Down(first), rest)) = steps.split_first()
            && let Some(entry) = self.binds.lookup(first)
        {
            *start = entry.position();
            return rest;
        }
        steps
    }

    /// **Which tree serves a path in the one tree, and where inside it**: the second tree, from
    /// its own root, for a path that runs through its mount point; the first tree, unchanged, for
    /// everything else. This is the bookkeeping the one-tree presentation keeps out of sight: a path never
    /// says which tree it is in, and this is the one place that decides.
    ///
    /// Name: ratified 2026-11-20 (UTC).
    pub fn serving_tree(
        &self,
        path: &navigation::DirectoryPath,
    ) -> (navigation::GrantSide, navigation::DirectoryPath) {
        if let Some(sd) = &self.mounted {
            let m = &sd.mount;
            if path.depth() >= m.depth()
                && path.components().zip(m.components()).all(|(p, q)| p == q)
            {
                let mut inside = navigation::DirectoryPath::root();
                for component in path.components().skip(m.depth()) {
                    // The components after the mount point are a part of a path that fits, so
                    // each descent fits too.
                    let _ = inside.descend(component);
                }
                return (navigation::GrantSide::Mounted, inside);
            }
        }
        (navigation::GrantSide::Own, *path)
    }

    /// [`ShellHoldings::serving_tree`] reversed: the path in the one tree for a position inside `side`. What
    /// `caps` prints for a planned grant, which records the tree and the position rather than the
    /// path it came from.
    ///
    /// Name: ratified 2026-11-20 (UTC).
    pub fn path_in_one_tree(
        &self,
        side: navigation::GrantSide,
        position: &navigation::DirectoryPath,
    ) -> navigation::DirectoryPath {
        match (side, &self.mounted) {
            (navigation::GrantSide::Mounted, Some(sd)) => {
                let mut path = sd.mount;
                for component in position.components() {
                    // A position in the second tree comes from `serving_tree`, which took it off a
                    // path through the mount point, so the two together fit as that path did.
                    let _ = path.descend(component);
                }
                path
            }
            _ => *position,
        }
    }

    /// **`bind`'s mutator**: name a position this shell already reached some other way
    /// ([`navigation::Bindings::add`]'s own doc has the full design), refusing, in addition to everything
    /// the bind table itself refuses, a name that would hide the path to the mount point: a bound
    /// name wins over the literal first component of an absolute path.
    ///
    /// # Errors
    ///
    /// [`navigation::BindError::HidesMountPoint`] for the mount point's own name, and every refusal
    /// of [`navigation::Bindings::add`].
    ///
    /// Name: provisional.
    pub fn bind(
        &mut self,
        name: &[u8],
        position: navigation::DirectoryPath,
    ) -> Result<(), navigation::BindError> {
        if let Some(sd) = &self.mounted
            && sd.mount.component(0) == Some(name)
        {
            return Err(navigation::BindError::HidesMountPoint);
        }
        self.binds.add(name, position)
    }
}

#[cfg(test)]
mod tests;
