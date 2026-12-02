//! **Navigation in a system with no global namespace**.
//!
//! The pure half of the `cd`, `pwd` and `ls` builtins, which spawn nothing and confer no new
//! authority: the shell rebinds a directory capability it already holds. A name resolves once, at
//! the prompt, into a value ([`crate::FileGrant`]), so a child has no cwd to inherit. `/` is the
//! root of *your* namespace ([`Path::is_from_root`]), `..` stops at it ([`DirectoryPath::ascend`]), and `pwd`
//! renders relative to it ([`DirectoryPath::render`]), so every shell has its own root. [`Bindings`]
//! names positions, and [`GrantSide`] says which of a shell's two trees a directory is in.
//!
//! Name: provisional, minted 2026-11-19 (UTC) by lane milestone/1094-grant-plan-rulings-built, spelled out.

/// The deepest a shell tracks below its own root.
///
/// A bound rather than a policy: the shell keeps one directory capability per level so `..` can pop
/// one, and it has no allocator, so the stack is an array. Eight is far past any tree a demonstrator
/// walks by hand, and going deeper is [`PathError::TooDeep`] rather than a silently truncated path.
///
/// Name: ratified 2026-10-27 (#2797).
pub const MAXIMUM_DEPTH: usize = 8;

/// The longest single component a path may have, which is [`crate::MAXIMUM_FILE_NAME_BYTES`]: the last
/// component of a path can be a file, and a file may be named that long. So may a directory, and the
/// components the shell descends through are held together to [`MAXIMUM_PATH_BYTES`]
/// ([`DirectoryPath::descend`]). It is also [`crate::expansion::MAXIMUM_NAME_BYTES`]: one limit,
/// named here for the module that reads it.
///
/// Name: ratified 2026-11-20 (UTC).
pub const MAXIMUM_NAME_BYTES: usize = crate::MAXIMUM_FILE_NAME_BYTES;

/// **The bytes a [`DirectoryPath`] packs its components into**: each component as a length byte and
/// its bytes, one after another, as `nameset` packs a set. Two components of [`MAXIMUM_NAME_BYTES`]
/// fit, or eight of 63. A descent past it is [`PathError::PathTooLong`], never a truncation.
///
/// A bound internal to the shell, beside [`MAXIMUM_DEPTH`]: no wire carries a whole path. It is
/// what keeps a [`DirectoryPath`] near half a kibibyte, and the shell carries one by value in every
/// [`crate::ShellHoldings`], one in each [`BindEntry`] and several in an [`crate::Endowment`].
///
/// [`MAXIMUM_RENDERED_PATH_BYTES`] is this same value, named for the buffer a rendering needs.
///
/// Name: provisional.
pub const MAXIMUM_PATH_BYTES: usize = 512;

/// **The longest name `bind` gives a position.** A label the shell keeps and never sends, short
/// because a [`Bindings`] holds [`MAXIMUM_BINDS`] of them by value beside their positions.
///
/// Name: provisional.
pub const MAXIMUM_BOUND_NAME_BYTES: usize = 16;

// A packed component and a bound entry hold their name length as a `u8`, and two of the longest
// components fit in one path.
const _: () = assert!(MAXIMUM_NAME_BYTES <= u8::MAX as usize);
const _: () = assert!(MAXIMUM_BOUND_NAME_BYTES <= u8::MAX as usize);
const _: () = assert!(2 * (1 + MAXIMUM_NAME_BYTES) <= MAXIMUM_PATH_BYTES);

/// The bytes [`DirectoryPath::render`] can need: a slash where each packed length byte is, plus each
/// name, or the one slash a root renders as on its own. That is [`MAXIMUM_PATH_BYTES`] exactly, and
/// this constant is defined as it, so the two cannot drift apart.
///
/// Name: ratified 2026-11-20 (UTC).
pub const MAXIMUM_RENDERED_PATH_BYTES: usize = MAXIMUM_PATH_BYTES;

/// Why a token cannot be navigated. Each is a fact about the *name*, never about a permission,
/// which is the distinction the whole model rests on. The name is provisional.
///
/// Name: provisional (`PathRefusal` until the release review renamed it under the errors decision).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
#[non_exhaustive]
pub enum PathError {
    /// A component that is not a name: empty, longer than [`MAXIMUM_NAME_BYTES`], or carrying a byte a
    /// name cannot carry.
    NotAName,
    /// More components than [`MAXIMUM_DEPTH`], or a descent that would take the shell past it.
    TooDeep,
    /// A descent that would take the path's components past [`MAXIMUM_PATH_BYTES`] together.
    ///
    /// Name: provisional.
    PathTooLong,
    /// `..` at the root. The clamp, reported rather than silently ignored: at your root there is
    /// nothing above to name, and a shell that said nothing would leave a user believing they had
    /// moved.
    ///
    /// **An absolute path meets the same wall**, and that is the point of rooting one in your own
    /// namespace rather than in a global one: `/..` is refused here exactly as `..` at the root is,
    /// because both ask for the level above the only root there is.
    AtYourRoot,
}

impl PathError {
    /// The line the shell prints. In the capability model's voice, like [`crate::Error::message`]:
    /// each says what *is*, never what was denied.
    ///
    /// Name: provisional.
    pub fn message(self) -> &'static str {
        match self {
            PathError::NotAName => "that is not a name: one component, at most 252 bytes",
            PathError::TooDeep => "too deep: this shell tracks at most 8 levels below its root",
            PathError::PathTooLong => {
                "too long: this shell tracks at most 512 bytes of path below its root"
            }
            PathError::AtYourRoot => "you are at your root; there is nothing above it to name",
        }
    }
}

/// Prints [`PathError::message`].
impl core::fmt::Display for PathError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.message())
    }
}

impl core::error::Error for PathError {}

/// One step of a parsed path. `.` produces no step at all, and `..` produces [`Step::Up`], which the
/// shell executes by popping a capability rather than by sending a name.
///
/// Name: provisional.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Step<'a> {
    /// Descend into this component.
    Down(&'a [u8]),
    /// Go back to the parent, if there is one to go back to.
    Up,
}

/// A parsed path: a bounded sequence of [`Step`]s and where they start from, validated before
/// anything is sent.
///
/// Validation is up front and total, so `cd a/b/c` fails at the prompt when `c` is unnameable rather
/// than half way through, having already moved. The shell then walks the steps one at a time,
/// because **the filesystem contract takes a single component per request**, and this is where
/// "the resolver lives in the client's runtime" is actually true: the server never sees a path, and
/// open-by-path exists only inside a server, relative to one bound directory.
///
/// Name: provisional.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct Path<'a> {
    steps: [Step<'a>; MAXIMUM_DEPTH],
    n: usize,
    from_root: bool,
}

impl<'a> Path<'a> {
    /// Parse a token into a [`Path`], with no input or output and no capability consulted.
    ///
    /// Empty components are skipped, so `a//b` and `deeper/` mean what they do everywhere else; that is
    /// Unix's behavior and there is no divergence to earn. A leading `/` sets [`Path::is_from_root`],
    /// which is the biggest fact about the token and the only one the steps themselves cannot carry:
    /// `/a` and `a` parse to the same single step and mean different places.
    ///
    /// # Errors
    ///
    /// [`PathError::NotAName`] for an empty token or a component that is not a name, and
    /// [`PathError::TooDeep`] for more components than [`MAXIMUM_DEPTH`].
    ///
    /// Name: provisional.
    pub fn parse(token: &'a [u8]) -> Result<Self, PathError> {
        let from_root = token.first() == Some(&b'/');
        if token.is_empty() {
            return Err(PathError::NotAName);
        }
        let mut steps = [Step::Up; MAXIMUM_DEPTH];
        let mut n = 0;
        for part in token.split(|&b| b == b'/') {
            if part.is_empty() || part == b"." {
                continue;
            }
            if n == MAXIMUM_DEPTH {
                return Err(PathError::TooDeep);
            }
            steps[n] = if part == b".." {
                Step::Up
            } else {
                if !is_valid_component(part) {
                    return Err(PathError::NotAName);
                }
                Step::Down(part)
            };
            n += 1;
        }
        if n == 0 && !from_root {
            // `.` on its own: it names the place you already are, which no verb here needs and no verb
            // here can act on. Refusing it beats acting on a name the user did not type.
            //
            // **`/` on its own is not that case**, which is why the two are told apart here. It names
            // your root, which is a place you can go and a place you can list, and it is the one thing
            // `pwd` prints that a user would otherwise be unable to type back.
            return Err(PathError::NotAName);
        }
        Ok(Path {
            steps,
            n,
            from_root,
        })
    }

    /// The steps, in order.
    ///
    /// Name: provisional.
    pub fn steps(&self) -> &[Step<'a>] {
        &self.steps[..self.n]
    }

    /// **Whether the token began with `/`**, meaning it is resolved from the holder's own root
    /// rather than from where the holder is standing.
    ///
    /// This is the whole of what an absolute path is here, and it is a fact about the *token*
    /// rather than about any capability: the caller supplies the root, so a holder can only ever
    /// root a path in the one it has. There is no second namespace for this bit to select.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn is_from_root(&self) -> bool {
        self.from_root
    }

    /// The last component, and the steps that lead to the directory holding it.
    ///
    /// This is **resolve-at-grant-time** in one function: `wc logs/report.txt` is a grant of one
    /// file, and the shell has to know which directory to narrow before it can build the grant. A
    /// path whose last step is `..` designates a directory, not a file, so it has no answer here.
    ///
    /// Name: provisional.
    pub fn split_last_component(&self) -> Option<(&[Step<'a>], &'a [u8])> {
        match self.steps().split_last() {
            Some((Step::Down(name), lead)) => Some((lead, name)),
            _ => None,
        }
    }
}

/// Whether one component can be a name at all: [`crate::is_valid_file_name`], the crate's one
/// rule for a name, so a path's components and a granted name never disagree.
///
/// Name: ratified 2026-11-20 (UTC).
#[must_use]
pub fn is_valid_component(part: &[u8]) -> bool {
    crate::is_valid_file_name(part)
}

/// **Where a shell is, relative to its own root**: the components it descended through, and nothing
/// above them.
///
/// It is a value, not a handle, which is what makes [`crate::FileGrant`] able to carry one: a grant
/// planned at the prompt records the directory it was resolved against, and a later `cd` cannot
/// change what that grant means.
///
/// # Examples
///
/// ```
/// use grant_plan::navigation::{DirectoryPath, Path, PathError};
///
/// let here = DirectoryPath::root().resolve(&Path::parse(b"src/bin")?)?;
/// let mut buffer = [0; grant_plan::navigation::MAXIMUM_RENDERED_PATH_BYTES];
/// let length = here.render(&mut buffer);
/// assert_eq!(&buffer[..length], b"/src/bin");
/// // A walk is all or nothing: `..` past the root refuses and leaves the position as it was.
/// let mut walked = here;
/// assert_eq!(walked.apply(Path::parse(b"../../..")?.steps()), Err(PathError::AtYourRoot));
/// assert_eq!(walked, here);
/// # Ok::<(), PathError>(())
/// ```
///
/// Name: ratified 2026-11-20 (UTC).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct DirectoryPath {
    /// The components, packed: each a length byte and its bytes ([`MAXIMUM_PATH_BYTES`]). Every byte
    /// past `used` is zero.
    packed: [u8; MAXIMUM_PATH_BYTES],
    used: usize,
    depth: usize,
}

/// The components of a [`DirectoryPath`], in order. Made by
/// [`DirectoryPath::components`]. The name is provisional.
///
/// Name: provisional.
#[derive(Clone, Debug)]
#[must_use = "an iterator does nothing until it is read"]
pub struct Components<'a> {
    path: &'a DirectoryPath,
    front: usize,
}

impl<'a> Iterator for Components<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        let component = self.path.component(self.front)?;
        self.front += 1;
        Some(component)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let left = self.path.depth - self.front;
        (left, Some(left))
    }
}

impl ExactSizeIterator for Components<'_> {}

impl core::iter::FusedIterator for Components<'_> {}

/// Written as the path it means. The derived form is over 500 bytes of mostly zeroes, which turns any
/// assertion failure that carries one (and [`crate::Endowment`] carries one) into something nobody
/// will read.
impl core::fmt::Debug for DirectoryPath {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        if self.depth == 0 {
            return f.write_str("/");
        }
        for level in 0..self.depth {
            f.write_str("/")?;
            match core::str::from_utf8(self.component_unchecked(level)) {
                Ok(s) => f.write_str(s)?,
                Err(_) => write!(f, "{:?}", self.component_unchecked(level))?,
            }
        }
        Ok(())
    }
}

impl Default for DirectoryPath {
    fn default() -> Self {
        DirectoryPath::root()
    }
}

impl DirectoryPath {
    /// At the root of your namespace, which is where every shell starts and the only place a shell
    /// with no directory capability can be.
    ///
    /// Name: provisional.
    pub const fn root() -> Self {
        DirectoryPath {
            packed: [0; MAXIMUM_PATH_BYTES],
            used: 0,
            depth: 0,
        }
    }

    /// How many levels below the root, 0 at the root.
    ///
    /// Name: provisional.
    pub fn depth(&self) -> usize {
        self.depth
    }

    /// Whether this is the root of its namespace.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn is_root(&self) -> bool {
        self.depth == 0
    }

    /// Record a descent, or refuse it and stay where it is. The caller must not have sent the
    /// request when this refuses.
    ///
    /// # Errors
    ///
    /// - [`PathError::NotAName`] when `name` is not a component ([`is_valid_component`]).
    /// - [`PathError::TooDeep`] when the path is already [`MAXIMUM_DEPTH`] deep.
    /// - [`PathError::PathTooLong`] when the path would grow past [`MAXIMUM_PATH_BYTES`].
    ///
    /// # Examples
    ///
    /// ```
    /// use grant_plan::navigation::{DirectoryPath, PathError};
    ///
    /// let mut path = DirectoryPath::root();
    /// path.descend(b"logs")?;
    /// assert_eq!(path.last(), Some(&b"logs"[..]));
    /// // A component is one name, so a slash in it is refused and the path stays put.
    /// assert_eq!(path.descend(b"a/b"), Err(PathError::NotAName));
    /// assert_eq!(path.depth(), 1);
    /// # Ok::<(), PathError>(())
    /// ```
    ///
    /// Name: provisional.
    pub fn descend(&mut self, name: &[u8]) -> Result<(), PathError> {
        if !is_valid_component(name) {
            return Err(PathError::NotAName);
        }
        if self.depth == MAXIMUM_DEPTH {
            return Err(PathError::TooDeep);
        }
        if !self.has_room_for(name) {
            return Err(PathError::PathTooLong);
        }
        self.packed[self.used] = name.len() as u8;
        self.packed[self.used + 1..self.used + 1 + name.len()].copy_from_slice(name);
        self.used += 1 + name.len();
        self.depth += 1;
        Ok(())
    }

    /// Whether `name` fits in what is left of [`MAXIMUM_PATH_BYTES`], with its length byte.
    fn has_room_for(&self, name: &[u8]) -> bool {
        MAXIMUM_PATH_BYTES - self.used > name.len()
    }

    /// Where the component at `level` starts in `packed`: its length byte.
    fn start(&self, level: usize) -> usize {
        let mut at = 0;
        for _ in 0..level {
            at += 1 + self.packed[at] as usize;
        }
        at
    }

    /// Pop one level. **Refused at the root, which is the clamp**: there is nothing above it, so
    /// there is nothing to pop and no request to send.
    ///
    /// **The popped component is zeroed, not just forgotten**, so one place has one representation
    /// and the derived `PartialEq` means "the same position". Were it only to decrement the depth,
    /// `/logs` reached by `cd logs/x; cd ..` would compare unequal to `/logs` reached directly,
    /// because the stale `x` would still be in the array behind the depth.
    ///
    /// # Errors
    ///
    /// [`PathError::AtYourRoot`] at the root.
    ///
    /// Name: provisional.
    pub fn ascend(&mut self) -> Result<(), PathError> {
        if self.depth == 0 {
            return Err(PathError::AtYourRoot);
        }
        self.depth -= 1;
        let start = self.start(self.depth);
        self.packed[start..self.used].fill(0);
        self.used = start;
        Ok(())
    }

    /// The component at `level` (0 is the first below the root), or `None` at or past the
    /// path's [`depth`](DirectoryPath::depth), as [`slice::get`] answers an index past the end.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn component(&self, level: usize) -> Option<&[u8]> {
        (level < self.depth).then(|| self.component_unchecked(level))
    }

    /// The component at `level`, which the caller has checked is below the depth.
    fn component_unchecked(&self, level: usize) -> &[u8] {
        let start = self.start(level);
        &self.packed[start + 1..start + 1 + self.packed[start] as usize]
    }

    /// **The components, from the first below the root to the last**: nothing at the root.
    ///
    /// ```
    /// use grant_plan::navigation::DirectoryPath;
    ///
    /// let mut logs = DirectoryPath::root();
    /// logs.descend(b"logs")?;
    /// logs.descend(b"2026")?;
    /// assert!(logs.components().eq([&b"logs"[..], b"2026"]));
    /// assert_eq!(logs.component(1), Some(&b"2026"[..]));
    /// assert_eq!(logs.component(2), None);
    /// # Ok::<(), grant_plan::navigation::PathError>(())
    /// ```
    ///
    /// Name: provisional.
    pub fn components(&self) -> Components<'_> {
        Components {
            path: self,
            front: 0,
        }
    }

    /// The last component, or `None` at the root. What `ls` prints as a heading and what a shell
    /// needs to name the directory it is standing in.
    ///
    /// Name: provisional.
    pub fn last(&self) -> Option<&[u8]> {
        self.depth
            .checked_sub(1)
            .map(|l| self.component_unchecked(l))
    }

    /// Render as a path, **relative to this shell's root**: `/` at the root, `/a/b` below it. The
    /// leading slash is honest rather than borrowed: `/` is the root of *your* namespace, which is
    /// Plan 9's answer and the only one that does not imply a namespace above you.
    ///
    /// Returns the number of bytes written. `out` should be [`MAXIMUM_RENDERED_PATH_BYTES`] bytes; a shorter
    /// buffer truncates rather than panicking, because a shell rendering a prompt must not fault.
    ///
    /// Name: provisional.
    pub fn render(&self, out: &mut [u8]) -> usize {
        let mut n = 0;
        let mut put = |b: u8, n: &mut usize| {
            if *n < out.len() {
                out[*n] = b;
                *n += 1;
            }
        };
        if self.depth == 0 {
            put(b'/', &mut n);
            return n;
        }
        for level in 0..self.depth {
            put(b'/', &mut n);
            for &b in self.component_unchecked(level) {
                put(b, &mut n);
            }
        }
        n
    }

    /// Apply a sequence of steps, as [`Path::parse`] parsed them, **without sending anything**: this is the
    /// planning half, used to resolve a name at grant time. The shell's `cd` walks the same steps
    /// against real capabilities and keeps this in step with them.
    ///
    /// **All of it or none of it**: a step that cannot be taken leaves the position exactly where it
    /// was. `cd a/b` failing at `b` and leaving you in `a` is the shape of bug that makes the next
    /// command act somewhere the user did not think they were, and Unix's `chdir` does not do it
    /// either. The shell's `cd` unwinds the capabilities it opened for the same reason.
    ///
    /// # Errors
    ///
    /// The first refusal a step meets: [`PathError::AtYourRoot`] for `..` at the root, or what
    /// [`DirectoryPath::descend`] refuses for a name. The position stays where it was.
    ///
    /// Name: provisional.
    pub fn apply(&mut self, steps: &[Step<'_>]) -> Result<(), PathError> {
        let mut next = *self;
        for step in steps {
            match step {
                Step::Up => next.ascend()?,
                Step::Down(name) => next.descend(name)?,
            }
        }
        *self = next;
        Ok(())
    }

    /// **Where a token leaves you**, which is [`apply`](DirectoryPath::apply) with the one thing a token
    /// carries that a step sequence does not: whether it started at your root.
    ///
    /// Every caller that resolves a *token* uses this rather than `apply`, which would silently
    /// resolve a `/` path from wherever the holder stands. It returns a new position rather than
    /// moving, because a grant is planned against where a token lands while the shell stays put.
    ///
    /// # Errors
    ///
    /// The refusals of [`DirectoryPath::apply`], for the token's steps.
    ///
    /// Name: provisional.
    pub fn resolve(&self, p: &Path<'_>) -> Result<DirectoryPath, PathError> {
        let mut next = if p.is_from_root() {
            DirectoryPath::root()
        } else {
            *self
        };
        next.apply(p.steps())?;
        Ok(next)
    }
}

/// **Which tree a directory is in**: the shell's own, or the one mounted beside it
/// ([`crate::MountedTree`]). The planner answers it with every directory grant
/// ([`crate::ShellHoldings`]), so the shell knows which capability to derive the grant from.
/// The variant names are provisional.
///
/// Name: ratified 2026-11-20 (UTC).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum GrantSide {
    /// The shell's own tree, the one its `/` names.
    Own,
    /// The mounted tree, reached through the first component of its path.
    Mounted,
}

/// How many names one [`Bindings`] can hold.
///
/// Name: ratified 2026-10-27 (#2797).
pub const MAXIMUM_BINDS: usize = 4;

/// One name a shell has bound to a position it already reached some other way.
///
/// Name: provisional.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct BindEntry {
    name: [u8; MAXIMUM_BOUND_NAME_BYTES],
    name_length_bytes: u8,
    /// Name: ratified 2026-11-20 (UTC).
    position: DirectoryPath,
}

impl BindEntry {
    /// The name an absolute path's first component must match to reach this entry.
    ///
    /// Name: provisional.
    pub fn name(&self) -> &[u8] {
        &self.name[..self.name_length_bytes as usize]
    }

    /// Where this entry points, **before** anything after the bound name in a token is applied.
    ///
    /// Name: provisional, minted 2026-11-19 (UTC) by lane milestone/1094-grant-plan-rulings-built.
    pub fn position(&self) -> DirectoryPath {
        self.position
    }
}

/// Why [`Bindings::add`] refused. Each variant is a fact about the *table or the name*, the same
/// discipline [`PathError`] states for a path: never a permission, always a shape or a slot. The
/// name is provisional.
///
/// Name: provisional (`BindRefusal` until the release review renamed it under the errors decision).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
#[non_exhaustive]
pub enum BindError {
    /// The token is not a single nameable component: empty, too long, or carrying `/`.
    NotAName,
    /// This name is already bound. `bind` does not silently replace an entry, because a rebind a
    /// user did not intend is exactly the kind of quiet authority change refused elsewhere;
    /// unbinding first is one more word and never an ambiguity.
    AlreadyBound,
    /// [`MAXIMUM_BINDS`] entries are already in use.
    TooMany,
    /// This name is the first component of the path to a mounted tree ([`crate::MountedTree`]).
    /// A bound name wins over the literal first component of an absolute path, so binding it
    /// would hide the mount point. The name is provisional.
    HidesMountPoint,
}

impl BindError {
    /// The line the shell prints, in [`PathError::message`]'s voice: what *is*, never what was
    /// denied.
    ///
    /// Name: provisional.
    pub fn message(self) -> &'static str {
        match self {
            BindError::NotAName => "that is not a name: one component, at most 16 bytes",
            BindError::AlreadyBound => "that name is already bound; unbind it first",
            BindError::TooMany => "too many bound names: this shell tracks at most 4",
            BindError::HidesMountPoint => "that name leads to where a tree is mounted",
        }
    }
}

/// Prints [`BindError::message`].
impl core::fmt::Display for BindError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.message())
    }
}

impl core::error::Error for BindError {}

/// A shell's bound names, `bind`'s namespace: [`MAXIMUM_BINDS`] slots, no allocator, exactly
/// [`DirectoryPath`]'s own shape. A [`BindEntry`] is a value, a [`DirectoryPath`] under a name, with no capability slot
/// and no lifetime, and it resolves through [`DirectoryPath::apply`], so a bound name reaches nothing a
/// direct walk could not. One entry per name: a second bind of a name is refused, never shadowing.
///
///
/// Name: provisional.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct Bindings {
    entries: [Option<BindEntry>; MAXIMUM_BINDS],
}

impl Default for Bindings {
    fn default() -> Self {
        Bindings::none()
    }
}

impl Bindings {
    /// No names bound, `const` so a `ShellHoldings` built at compile time (a host test's fixed
    /// fixtures) can name one without reaching for a non-`const` `Default`.
    ///
    /// Name: provisional.
    pub const fn none() -> Self {
        Bindings {
            entries: [None; MAXIMUM_BINDS],
        }
    }

    /// Bind `name` to `pos`, a path in the one tree the shell presents. Refuses a name that cannot be a component, one already
    /// bound, or a full table; never overwrites.
    ///
    /// # Errors
    ///
    /// - [`BindError::NotAName`] when `name` is not a component or is longer than
    ///   [`MAXIMUM_BOUND_NAME_BYTES`].
    /// - [`BindError::AlreadyBound`] when `name` is bound already.
    /// - [`BindError::TooMany`] when every one of the [`MAXIMUM_BINDS`] entries is taken.
    ///
    /// Name: provisional.
    pub fn add(&mut self, name: &[u8], position: DirectoryPath) -> Result<(), BindError> {
        if !is_valid_component(name) || name.len() > MAXIMUM_BOUND_NAME_BYTES {
            return Err(BindError::NotAName);
        }
        if self.lookup(name).is_some() {
            return Err(BindError::AlreadyBound);
        }
        let slot = self
            .entries
            .iter_mut()
            .find(|e| e.is_none())
            .ok_or(BindError::TooMany)?;
        let mut packed = [0u8; MAXIMUM_BOUND_NAME_BYTES];
        packed[..name.len()].copy_from_slice(name);
        *slot = Some(BindEntry {
            name: packed,
            name_length_bytes: name.len() as u8,
            position,
        });
        Ok(())
    }

    /// The entry bound to `name`, if any.
    ///
    /// Name: provisional.
    pub fn lookup(&self, name: &[u8]) -> Option<&BindEntry> {
        self.entries.iter().flatten().find(|e| e.name() == name)
    }

    /// Every bound entry, in the order they were added. What `caps` needs to print a namespace
    /// section with more than the two grant rows in it.
    ///
    /// Name: provisional.
    pub fn iter(&self) -> impl Iterator<Item = &BindEntry> {
        self.entries.iter().flatten()
    }
}

#[cfg(kani)]
mod verification;

#[cfg(test)]
mod tests {
    use super::*;

    /// A component past the depth is `None`, where it was an empty slice or a panic.
    #[test]
    fn a_component_past_the_depth_is_none_even_on_a_full_path() {
        let mut full = DirectoryPath::root();
        for name in [b"a", b"b", b"c", b"d", b"e", b"f", b"g", b"h"] {
            full.descend(name).unwrap();
        }
        assert_eq!(full.depth(), MAXIMUM_DEPTH);
        assert_eq!(full.component(MAXIMUM_DEPTH - 1), Some(&b"h"[..]));
        assert_eq!(full.component(MAXIMUM_DEPTH), None);
        assert_eq!(full.components().len(), MAXIMUM_DEPTH);
        let mut short = DirectoryPath::root();
        short.descend(b"a").unwrap();
        assert_eq!(short.component(1), None);
        assert_eq!(DirectoryPath::root().components().next(), None);
        let mut walked = full.components();
        walked.next();
        assert_eq!(
            walked.size_hint(),
            (MAXIMUM_DEPTH - 1, Some(MAXIMUM_DEPTH - 1))
        );
        assert_eq!(walked.last(), Some(&b"h"[..]));
    }

    /// **A descent past the deepest level the shell tracks is refused**, however short the name,
    /// and a name that is not a component is refused at the root, however much room is left.
    #[test]
    fn descend_refuses_past_the_depth_and_a_non_component() {
        let mut path = DirectoryPath::root();
        assert_eq!(path.descend(b"a/b"), Err(PathError::NotAName));
        assert_eq!(path.descend(b""), Err(PathError::NotAName));
        assert!(path.is_root());
        for _ in 0..MAXIMUM_DEPTH {
            assert_eq!(path.descend(b"a"), Ok(()));
        }
        assert_eq!(path.descend(b"a"), Err(PathError::TooDeep));
        assert_eq!(path.depth(), MAXIMUM_DEPTH);
    }

    /// **A bound name may be exactly [`MAXIMUM_BOUND_NAME_BYTES`] long, and one byte more is
    /// refused.**
    #[test]
    fn a_bound_name_is_held_to_its_bound_inclusively() {
        let longest = [b'b'; MAXIMUM_BOUND_NAME_BYTES + 1];
        let mut bindings = Bindings::none();
        assert_eq!(
            bindings.add(&longest, DirectoryPath::root()),
            Err(BindError::NotAName)
        );
        assert_eq!(
            bindings.add(&longest[..MAXIMUM_BOUND_NAME_BYTES], DirectoryPath::root()),
            Ok(())
        );
        assert_eq!(
            bindings.add(
                &longest[..MAXIMUM_BOUND_NAME_BYTES - 1],
                DirectoryPath::root()
            ),
            Ok(())
        );
    }

    /// Two routes to one position compare equal, which the derived `PartialEq` only promises if
    /// [`DirectoryPath::ascend`] leaves no stale component behind.
    #[test]
    fn two_routes_to_one_position_are_equal() {
        let mut direct = DirectoryPath::root();
        assert!(direct.descend(b"logs").is_ok());
        let mut around = DirectoryPath::root();
        assert!(around.descend(b"logs").is_ok());
        assert!(around.descend(b"longer-name").is_ok());
        assert!(around.ascend().is_ok());
        assert_eq!(around, direct);
        assert!(around.ascend().is_ok());
        assert!(around.descend(b"x").is_ok());
        let mut x = DirectoryPath::root();
        assert!(x.descend(b"x").is_ok());
        assert_eq!(around, x, "a shorter name over a longer one leaves no tail");
    }

    /// Assert what `pwd` would print. A helper rather than a returned `String` because this crate is
    /// `no_std` and has no allocator, in tests or out.
    fn assert_pwd(working_directory: &DirectoryPath, want: &[u8]) {
        let mut buf = [0u8; MAXIMUM_RENDERED_PATH_BYTES];
        let n = working_directory.render(&mut buf);
        assert_eq!(
            core::str::from_utf8(&buf[..n]),
            core::str::from_utf8(want),
            "pwd",
        );
    }

    /// Walk a token from a starting position, the way `cd` does.
    fn cd(working_directory: &mut DirectoryPath, token: &str) -> Result<(), PathError> {
        let p = Path::parse(token.as_bytes())?;
        *working_directory = working_directory.resolve(&p)?;
        Ok(())
    }

    /// Capture `{:?}` without an allocator, for the same reason [`assert_pwd`] takes a buffer:
    /// this crate has no `String`, in tests or out.
    fn assert_debug(v: &dyn core::fmt::Debug, want: &str) {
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
        let mut buf = Buf {
            bytes: [0; 64],
            n: 0,
        };
        write!(buf, "{v:?}").unwrap();
        assert_eq!(core::str::from_utf8(&buf.bytes[..buf.n]), Ok(want));
    }

    /// The wording, exactly. Each message is the fixed half of a line the prompt prints, so a
    /// drift here is user-visible; a containment check would also pass an empty string.
    #[test]
    fn each_refusal_is_its_own_exact_sentence() {
        assert_eq!(
            PathError::NotAName.message(),
            "that is not a name: one component, at most 252 bytes",
        );
        assert_eq!(
            PathError::PathTooLong.message(),
            "too long: this shell tracks at most 512 bytes of path below its root",
        );
        assert_eq!(
            PathError::TooDeep.message(),
            "too deep: this shell tracks at most 8 levels below its root",
        );
        assert_eq!(
            PathError::AtYourRoot.message(),
            "you are at your root; there is nothing above it to name",
        );
    }

    /// `{:?}` on a position prints the path it means, which is the reason the impl is written by
    /// hand; pinned exactly, like a message, because every failing assertion that carries an
    /// endowment renders one. `last` and `is_root` ride along: they are the same two facts (the
    /// root, and the deepest component) read without a formatter.
    #[test]
    fn a_position_debugs_as_the_path_it_means() {
        let mut working_directory = DirectoryPath::root();
        assert_debug(&working_directory, "/");
        assert_eq!(
            working_directory.last(),
            None,
            "the root has no last component"
        );
        cd(&mut working_directory, "a/b").unwrap();
        assert_debug(&working_directory, "/a/b");
        assert!(!working_directory.is_root());
        assert_eq!(working_directory.last(), Some(&b"b"[..]));
    }

    /// `MAXIMUM_RENDERED_PATH_BYTES` is the worst case exactly: a position that fills
    /// [`MAXIMUM_PATH_BYTES`] renders a slash for each length byte, so it fills every byte of the
    /// buffer, and a root's lone slash is one. Slack would hide a truncation bug behind a buffer that
    /// always happened to fit; a byte short would truncate a real prompt.
    #[test]
    fn render_maximum_is_the_worst_case_exactly() {
        let mut working_directory = DirectoryPath::root();
        for _ in 0..MAXIMUM_DEPTH {
            assert!(
                working_directory
                    .descend(&[b'e'; MAXIMUM_PATH_BYTES / MAXIMUM_DEPTH - 1])
                    .is_ok()
            );
        }
        let mut buf = [0u8; MAXIMUM_RENDERED_PATH_BYTES];
        let n = working_directory.render(&mut buf);
        assert_eq!(n, MAXIMUM_RENDERED_PATH_BYTES);
        // And nothing was truncated to make that true: a wider buffer renders the same count.
        let mut wide = [0u8; 2 * MAXIMUM_RENDERED_PATH_BYTES];
        assert_eq!(working_directory.render(&mut wide), n);
    }

    /// **`pwd` is relative to your root**, and the root renders as `/` because it is the root of the
    /// only namespace you have.
    #[test]
    fn pwd_is_relative_to_your_own_root() {
        let mut working_directory = DirectoryPath::root();
        assert_pwd(&working_directory, b"/");
        assert!(working_directory.is_root());

        cd(&mut working_directory, "logs").unwrap();
        assert_pwd(&working_directory, b"/logs");
        cd(&mut working_directory, "2026/july").unwrap();
        assert_pwd(&working_directory, b"/logs/2026/july");
        assert_eq!(working_directory.depth(), 3);
    }

    /// **`..` stops at your root**, which is the divergence and the safety property in one line. It
    /// is not a check on a path: at the root there is no capability to pop, so there is nothing to
    /// get wrong, and no request is sent for the filesystem server to have to refuse.
    #[test]
    fn dot_dot_clamps_at_your_root_and_never_climbs_out() {
        let mut working_directory = DirectoryPath::root();
        assert_eq!(cd(&mut working_directory, ".."), Err(PathError::AtYourRoot));
        assert_pwd(&working_directory, b"/"); // "a refused `..` must not have moved anything"

        cd(&mut working_directory, "a/b").unwrap();
        cd(&mut working_directory, "..").unwrap();
        assert_pwd(&working_directory, b"/a");
        cd(&mut working_directory, "..").unwrap();
        assert_pwd(&working_directory, b"/");

        // No number of `..` in one token gets above it either, and the whole token is refused, so
        // the shell has not moved part of the way out.
        let mut working_directory = DirectoryPath::root();
        cd(&mut working_directory, "a").unwrap();
        assert_eq!(
            cd(&mut working_directory, "../../.."),
            Err(PathError::AtYourRoot)
        );
        assert_pwd(&working_directory, b"/a"); // "a refused path must move nothing at all"
    }

    /// `..` inside a path composes the way it does everywhere, as long as it stays inside.
    #[test]
    fn dot_dot_composes_inside_a_path() {
        let mut working_directory = DirectoryPath::root();
        cd(&mut working_directory, "a/b/../c").unwrap();
        assert_pwd(&working_directory, b"/a/c");
        cd(&mut working_directory, "./d/.").unwrap();
        assert_pwd(&working_directory, b"/a/c/d");
    }

    /// **`/` is the root of your own namespace**, which is Plan 9's answer: the syntax survives,
    /// and what it roots in is the one directory capability the holder was granted.
    #[test]
    fn an_absolute_path_is_rooted_in_your_own_namespace() {
        let p = Path::parse(b"/etc/passwd").unwrap();
        assert!(p.is_from_root());
        assert_eq!(p.steps(), &[Step::Down(b"etc"), Step::Down(b"passwd")]);

        // `/` alone is your root: a place, not a name, so it has no final component to act on.
        let root = Path::parse(b"/").unwrap();
        assert!(root.is_from_root());
        assert!(root.steps().is_empty());
        assert_eq!(root.split_last_component(), None);

        // A relative token that merely contains a slash is unchanged, and is *not* from the root.
        assert!(!Path::parse(b"a/b").unwrap().is_from_root());
    }

    /// **An absolute path means the same place wherever you stand**, which is the whole of what
    /// the leading `/` buys and the one thing a step sequence cannot say on its own.
    #[test]
    fn an_absolute_path_does_not_depend_on_where_you_are() {
        let mut deep = DirectoryPath::root();
        cd(&mut deep, "a/b/c").unwrap();
        let mut shallow = DirectoryPath::root();

        cd(&mut deep, "/logs/2026").unwrap();
        cd(&mut shallow, "/logs/2026").unwrap();
        assert_pwd(&deep, b"/logs/2026");
        assert_pwd(&shallow, b"/logs/2026");

        // `pwd`'s output is a token you can type back: the round trip.
        let mut buf = [0u8; MAXIMUM_RENDERED_PATH_BYTES];
        let n = deep.render(&mut buf);
        let mut elsewhere = DirectoryPath::root();
        cd(&mut elsewhere, "somewhere/else").unwrap();
        let p = Path::parse(&buf[..n]).unwrap();
        assert_eq!(elsewhere.resolve(&p).unwrap(), deep);
    }

    /// **An absolute path stops at your root exactly as `..` does**, which is why rooting the
    /// syntax in your own namespace grants nothing: there is no level above the root to name, and
    /// `/..` asks for the same nonexistent place that `..` at the root asks for.
    #[test]
    fn an_absolute_path_cannot_climb_above_your_root() {
        let mut working_directory = DirectoryPath::root();
        cd(&mut working_directory, "a/b").unwrap();
        assert_eq!(
            cd(&mut working_directory, "/.."),
            Err(PathError::AtYourRoot)
        );
        assert_eq!(
            cd(&mut working_directory, "/../../elsewhere"),
            Err(PathError::AtYourRoot)
        );
        assert_eq!(
            cd(&mut working_directory, "/a/../../b"),
            Err(PathError::AtYourRoot)
        );
        // A refused absolute path moves nothing, the same all-or-nothing rule a relative one has.
        assert_pwd(&working_directory, b"/a/b");
    }

    /// **What an absolute path reaches, a walk could already have reached**: `/a/b` from anywhere
    /// is `cd` to the root and then two descents, so the syntax adds no reach. That is the
    /// property that keeps a namespace from becoming ambient authority, and it is stated here as
    /// an equality between two ways of arriving rather than as a claim in prose.
    #[test]
    fn an_absolute_path_reaches_exactly_what_a_walk_from_the_root_reaches() {
        for token in ["/a/b", "/logs/2026/july", "/", "/a/b/../c"] {
            let mut absolute = DirectoryPath::root();
            cd(&mut absolute, "somewhere/deep").unwrap();
            cd(&mut absolute, token).unwrap();

            let mut walked = DirectoryPath::root();
            for step in Path::parse(token.as_bytes()).unwrap().steps() {
                match step {
                    Step::Down(name) => assert!(walked.descend(name).is_ok()),
                    Step::Up => assert!(walked.ascend().is_ok()),
                }
            }
            assert_eq!(absolute, walked, "{token} did not land where a walk lands");
        }
    }

    /// The component rules, which are the filesystem server's own, checked at the prompt so a request that
    /// cannot succeed is never sent.
    #[test]
    fn a_component_that_cannot_be_a_name_is_refused_before_anything_is_sent() {
        assert_eq!(Path::parse(b""), Err(PathError::NotAName));
        assert_eq!(Path::parse(b"."), Err(PathError::NotAName));
        let mut long = [b'/'; MAXIMUM_NAME_BYTES + 3];
        long[1..MAXIMUM_NAME_BYTES + 2].fill(b'n');
        assert_eq!(
            Path::parse(&long[..MAXIMUM_NAME_BYTES + 2]),
            Err(PathError::NotAName),
            "/ and one byte too many"
        );
        let mut under = [b'n'; MAXIMUM_NAME_BYTES + 3];
        under[..2].copy_from_slice(b"a/");
        assert_eq!(
            Path::parse(&under),
            Err(PathError::NotAName),
            "a/ and one byte too many"
        );
        // A directory may be named as long as a file, and the shell can stand in it.
        assert!(Path::parse(b"a/least_authority_demo").is_ok());
        let mut working_directory = DirectoryPath::root();
        assert_eq!(cd(&mut working_directory, "seventeen-bytes!!"), Ok(()));
        assert_eq!(working_directory.last(), Some(&b"seventeen-bytes!!"[..]));
        assert_eq!(Path::parse(b"a/b\\c"), Err(PathError::NotAName));
        assert_eq!(Path::parse(b"a:b"), Err(PathError::NotAName));
        // Nine components, one more than the shell tracks. Refused rather than truncated: a
        // truncated path names a different directory.
        assert_eq!(Path::parse(b"a/a/a/a/a/a/a/a/a"), Err(PathError::TooDeep));
    }

    /// A descent past the depth the shell tracks is refused, and refused **before** it moves.
    #[test]
    fn a_path_deeper_than_the_shell_tracks_is_refused_rather_than_truncated() {
        let mut working_directory = DirectoryPath::root();
        for _ in 0..MAXIMUM_DEPTH {
            cd(&mut working_directory, "d").unwrap();
        }
        assert_eq!(cd(&mut working_directory, "d"), Err(PathError::TooDeep));
        assert_eq!(working_directory.depth(), MAXIMUM_DEPTH);
    }

    /// The path's bytes are a bound of their own: two of the longest names fit, a third is
    /// refused before the shell moves, and a pop gives its bytes back whole.
    #[test]
    fn a_path_longer_than_the_shell_tracks_is_refused_rather_than_truncated() {
        let longest = [b'n'; MAXIMUM_NAME_BYTES];
        let mut working_directory = DirectoryPath::root();
        assert!(working_directory.descend(&longest).is_ok());
        assert!(working_directory.descend(&longest).is_ok());
        let two = working_directory;
        assert_eq!(
            working_directory.apply(&[Step::Down(b"sixsix")]),
            Err(PathError::PathTooLong),
            "two of the longest names leave six bytes, one short of a six-byte component"
        );
        let mut refused = working_directory;
        assert_eq!(refused.descend(b"sixsix"), Err(PathError::PathTooLong));
        let mut five = working_directory;
        assert!(
            five.descend(b"five!").is_ok(),
            "and room for a five-byte one"
        );
        assert_eq!(
            working_directory, two,
            "a refused descent leaves the shell where it was"
        );
        assert_eq!(working_directory.component(1), Some(&longest[..]));

        assert_eq!(working_directory.ascend(), Ok(()));
        assert!(working_directory.descend(b"short").is_ok());
        let mut direct = DirectoryPath::root();
        assert!(direct.descend(&longest).is_ok());
        assert!(direct.descend(b"short").is_ok());
        assert_eq!(
            working_directory, direct,
            "a popped component leaves nothing behind that tells two equal positions apart"
        );
    }

    /// The grant-time split: the directory to narrow, and the one name in it.
    #[test]
    fn a_token_splits_into_the_directory_to_resolve_and_the_final_name() {
        let p = Path::parse(b"logs/2026/report.txt").unwrap();
        let (lead, name) = p.split_last_component().unwrap();
        assert_eq!(name, b"report.txt");
        assert_eq!(lead, &[Step::Down(b"logs"), Step::Down(b"2026")]);

        // A bare name is the common case: no lead, and the name is resolved where you stand.
        let p = Path::parse(b"report.txt").unwrap();
        let (lead, name) = p.split_last_component().unwrap();
        assert!(lead.is_empty());
        assert_eq!(name, b"report.txt");

        // A path ending in `..` designates a directory, so it cannot be the file half of a grant.
        assert!(
            Path::parse(b"a/..")
                .unwrap()
                .split_last_component()
                .is_none()
        );
    }

    /// A render into a short buffer truncates instead of faulting: a shell drawing a prompt must
    /// never be the thing that takes the session down.
    #[test]
    fn rendering_into_a_short_buffer_truncates_rather_than_faulting() {
        let mut working_directory = DirectoryPath::root();
        cd(&mut working_directory, "abc/def").unwrap();
        let mut small = [0u8; 5];
        let n = working_directory.render(&mut small);
        assert_eq!(&small[..n], b"/abc/");
        let mut none = [0u8; 0];
        assert_eq!(working_directory.render(&mut none), 0);
    }

    // ---- `bind`: a value under a name ----

    /// A name already bound refuses a second bind, and the first is untouched: no silent
    /// shadowing, because a rebind the user did not ask for is exactly the quiet authority change
    /// this project refuses elsewhere.
    #[test]
    fn a_name_already_bound_refuses_a_second_bind() {
        let mut binds = Bindings::default();
        let mut first = DirectoryPath::root();
        first.descend(b"a").unwrap();
        binds.add(b"x", first).unwrap();
        let mut second = DirectoryPath::root();
        second.descend(b"b").unwrap();
        assert_eq!(binds.add(b"x", second), Err(BindError::AlreadyBound),);
        // Still resolves to the first, untouched.
        assert_eq!(binds.lookup(b"x").unwrap().position(), first);
    }

    /// The table holds at most [`MAXIMUM_BINDS`], loud rather than silently dropping one.
    #[test]
    fn the_table_refuses_a_bind_past_its_capacity() {
        let mut binds = Bindings::default();
        for i in 0..MAXIMUM_BINDS {
            let name = [b'a' + i as u8];
            binds.add(&name, DirectoryPath::root()).unwrap();
        }
        assert_eq!(
            binds.add(b"one-too-many", DirectoryPath::root()),
            Err(BindError::TooMany),
        );
    }

    /// A name that cannot be a component at all is refused before it ever reaches the table, the
    /// same rule [`is_valid_component`] already enforces for every other name in this module.
    #[test]
    fn an_unnameable_bind_target_is_refused() {
        let mut binds = Bindings::default();
        assert_eq!(
            binds.add(b"a/b", DirectoryPath::root()),
            Err(BindError::NotAName),
        );
        assert_eq!(
            binds.add(b"", DirectoryPath::root()),
            Err(BindError::NotAName)
        );
    }

    /// [`BindError::message`], pinned exactly, [`each_refusal_is_its_own_exact_sentence`]'s
    /// reason: each is a fixed half of a line the prompt prints.
    #[test]
    fn each_bind_refusal_is_its_own_exact_sentence() {
        assert_eq!(
            BindError::NotAName.message(),
            "that is not a name: one component, at most 16 bytes",
        );
        assert_eq!(
            BindError::AlreadyBound.message(),
            "that name is already bound; unbind it first",
        );
        assert_eq!(
            BindError::TooMany.message(),
            "too many bound names: this shell tracks at most 4",
        );
        assert_eq!(
            BindError::HidesMountPoint.message(),
            "that name leads to where a tree is mounted",
        );
    }
}
