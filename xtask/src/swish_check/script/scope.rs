//! **The scoped block** (milestone 52 (subshells without `fork`), DECISIONS §160 (what a subshell copies)): `scope { commands }` puts back the
//! directory and the bound names its commands changed, on the way out, whether they worked or not.
//! It refuses before it runs what it could not put back, and `( ... )` is a refusal that names the
//! two forms that replaced it.
//!
//! Name: provisional (milestone 52, 2026-10-27 UTC).

use super::*;

/// **A `swish -c` line whose child never ends**, so only a `^C` brings the prompt back
/// (nifeos/nife#4774). [`SWISH_CHECK_INTERRUPTED`] names it.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/swish-c-interrupt.
pub(super) const CHILD_NEVER_ENDS: &str = "swish -c 'job_sleeper 0 --mem 4'";

/// **A `swish -c` line whose child outlives many beats before its `^C`**: the gate presses `^C`
/// only once the child has printed `/scopes` and 300 ms more have passed, so the region has arrived
/// and about thirty of the parent's ten-millisecond beats have ended without a `^C`
/// (nifeos/nife#4811). [`INTERRUPTED_LATE`] names the cue and the pause.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/swish-c-interrupt.
pub(super) const CHILD_OUTLIVES_BEATS: &str = "swish -c 'cd scopes ; pwd ; job_sleeper 0 --mem 4'";

/// **The console's ledger row before a child is interrupted** (nifeos/nife#4824, J9): the line the
/// gate types, whose first `Yours:` row the `interrupted_child_ledger_failure` verdict compares
/// whole with the row after [`CONSOLE_LEDGER_AFTER`].
///
/// Name: provisional, minted 2026-12-18 (UTC) by lane/spawn-memory-broker.
pub(in crate::swish_check) const CONSOLE_LEDGER_BEFORE: &str = "echo child-ledger-before; free";

/// **A `swish -c` line the gate interrupts with `^C`** (nifeos/nife#4824, J9): the child holds a
/// `job_sleeper` and its slice, and the parent's row is read again after the child is torn down.
/// [`SWISH_CHECK_INTERRUPTED`] names it, and [`CONSOLE_LEDGER_AFTER`] reads the row that follows.
///
/// Name: provisional, minted 2026-12-18 (UTC) by lane/spawn-memory-broker.
pub(in crate::swish_check) const CHILD_LEDGER_INTERRUPT: &str = "swish -c 'job_sleeper 0 --mem 8'";

/// **The console's ledger row after that child's `^C`** (nifeos/nife#4824, J9): the row has to be
/// the one [`CONSOLE_LEDGER_BEFORE`] read, so the child's slice and process region came back with
/// it.
///
/// Name: provisional, minted 2026-12-18 (UTC) by lane/spawn-memory-broker.
pub(in crate::swish_check) const CONSOLE_LEDGER_AFTER: &str = "echo child-ledger-after; free";

/// The scoped-block rows of [`SWISH_CHECK_SCRIPT`], in table order.
pub(super) const LINES: &[Line] = &[
    // The block starts from the root so every `ls` below has one answer.
    line(0, "cd /", &[]),
    line(0, "mkdir scopes", &[]),
    // **A `cd` inside the block does not leak.** `pwd` inside says where the block stands, and the
    // `ls` after it lists the root, which holds `scopes`. A leak would list `scopes`'s own (empty)
    // contents.
    line(0, "scope { cd scopes ; pwd }", &["/scopes"]),
    line(0, "ls", &["scopes"]),
    // **A bound name does not leak.** Inside the block the name reaches the directory it was filed
    // for; after it, the name reaches nothing.
    line(
        0,
        "scope { bind scopes inner ; cd /inner ; pwd }",
        &["/scopes"],
    ),
    line(0, "cd /inner", &["no such name in this directory"]),
    // **The block's status is its last command's**, so the connectors around it read the commands
    // inside it.
    line(
        0,
        "scope { cd scopes && echo kept } && echo after",
        &["kept", "after"],
    ),
    // **A block that fails still puts everything back.** The second `cd` fails, the block says why
    // and answers with a failure, and the root is where this shell stands.
    line(
        0,
        "scope { cd scopes ; cd nowhere } || echo failed",
        &["no such name in this directory", "failed"],
    ),
    line(0, "ls", &["scopes"]),
    // **What a block could not put back is refused before anything in it runs**, and the refusal
    // names the isolation form. Nothing started: `jobs` lists nothing after it.
    line(
        0,
        "scope { cd scopes ; interrupt_heeder & }",
        &["cannot put back a background job", "swish -c"],
    ),
    line(0, "ls", &["scopes"]),
    // **`( ... )` has no meaning here**, and the refusal points at both forms.
    line(
        0,
        "(cd scopes && ls)",
        &["( ) groups nothing in this shell", "scope {", "swish -c"],
    ),
    line(0, "ls", &["scopes"]),
    // **The isolation form runs a real child** (milestone 52, DECISIONS §160): `swish -c '<line>'`
    // starts a second shell holding only what this one derives from its own holdings, and what it
    // prints arrives on this screen. Its root is the directory its parent stands in, so `pwd` here
    // is `/` and `pwd` after a `cd` inside the child is `/scopes`, while this shell has not moved.
    line(0, "swish -c pwd", &["/"]),
    line(0, "swish -c 'cd scopes ; pwd'", &["/scopes"]),
    line(0, "pwd", &["/"]),
    // **`^C` reaches a child that never ends** (nifeos/nife#4774, ruled 2026-12-12 (UTC)): the
    // parent's wait reads the `^C` count every ten milliseconds, and one `^C` reclaims the child's
    // region and budget and releases its label, so the prompt comes back. This gate presses `^C`
    // once the parent says the child runs ([`super::SWISH_CHECK_INTERRUPTED`]), which may be before
    // the child has started; the sentence below is said either way, and the line after shows the
    // prompt is this shell's again.
    line(
        0,
        CHILD_NEVER_ENDS,
        &["the child shell was torn down and its memory reclaimed"],
    ),
    line(0, "echo after the child", &["after the child"]),
    // **A region kept across beats that end with no `^C`** is what lets this `^C` find the child:
    // the gate waits for the child's `/scopes` and 300 ms more, so the parent has seen about thirty
    // beats end first. The line above presses `^C` at once, which can come before the region.
    line(
        0,
        CHILD_OUTLIVES_BEATS,
        &[
            "/scopes",
            "^C: tearing the child shell down.",
            "the child shell was torn down and its memory reclaimed",
        ],
    ),
    line(
        0,
        "echo after the late interrupt",
        &["after the late interrupt"],
    ),
    // **The child's status is the line's**, as a scoped block's is its last command's: the
    // connectors around `swish -c` read the child, not the parent that waited for it.
    line(
        0,
        "swish -c 'echo from the child' && echo after",
        &["from the child", "after"],
    ),
    line(
        0,
        "swish -c 'cd nowhere' || echo failed",
        &["no such name in this directory", "failed"],
    ),
    // **A child cannot isolate again**: nobody waits for a grandchild, so the child says so itself
    // rather than starting one whose answer would go to a parent that has already reported.
    line(
        0,
        "swish -c 'swish -c \"echo nested\"'",
        &["an isolated child cannot isolate again"],
    ),
    // **A child cannot edit the installed programs** (DECISIONS §221 (the boot prompt is the
    // owner's console)): the spawn service answers every activation verb from a child's badge
    // `NotServedHere` before it reads the bytes. The file is not a program, so a vouch the service
    // had read would have been refused as one instead.
    line(0, "echo not a program > scopes/vouchme", &[]),
    line(
        0,
        "swish -c 'vouch scopes/vouchme' || echo not vouched",
        &[
            "refused: an isolated child cannot vouch; only the owner's console edits the installed programs",
            "not vouched",
        ],
    ),
    // **A child is not given the console's keyboard** (DECISIONS §221): a graphical terminal
    // session is refused for a child before anything is built. The boot shell's own
    // `graphical_terminal` line says there is no display, so this sentence is the child's refusal
    // and not the boot's. A program whose verb declares the console's input is refused the same
    // way by the service, but every such verb is an installer's, which the child refuses first
    // (below), and so is the installer; that refusal is checked on the host.
    line(
        0,
        "swish -c graphical_terminal || echo refused",
        &[
            "could not spawn (an isolated child is not given the console's keyboard or a graphical session)",
            "refused",
        ],
    ),
    // **A child holds one `std` job, but not the owner's console's own parts** (nifeos/nife#4773,
    // ruled 2026-12-12 (UTC), and step 3 fork A of nifeos/nife#4829): the catalog is the owner's
    // console's own, so `jig list` is refused by name; `jig list -u` asks for the activation
    // directory and `jig update` for the index store, each refused with its own word. An installer
    // verb is refused by the child's own budget first, as before.
    line(
        0,
        "swish -c 'jig list' || echo refused",
        &[
            "could not spawn (an isolated child is not given the package catalog)",
            "refused",
        ],
    ),
    line(
        0,
        "swish -c 'jig list -u' || echo refused",
        &[
            "could not spawn (an isolated child is not given the activation directory)",
            "refused",
        ],
    ),
    line(
        0,
        "swish -c 'jig update' || echo refused",
        &[
            "could not spawn (an isolated child is not given the index store)",
            "refused",
        ],
    ),
    line(
        0,
        "swish -c 'jig install greeting' || echo refused",
        &[
            "refused: jig needs 2432 pages and an isolated child has 462 for a job; nothing was run",
            "refused",
        ],
    ),
    // **A child holds no service authority** (ruled 2026-12-12 (UTC)): what it does not hold it
    // cannot reach, so a job whose manifest declares one is refused, and the refusal names it.
    // `date` declares the clock.
    line(
        0,
        "swish -c date || echo refused",
        &[
            "could not spawn (clock not passed to this child)",
            "refused",
        ],
    ),
    // **A child holds what its parent passed and nothing else.** `--pass clock` lets `date` run;
    // `--pass network` does not, since the list is a set and `clock` is not in it; two names in
    // either order pass both; and a name that is not passable (the installer is the owner's) is
    // refused at the prompt, with the sentence that lists the names.
    line(0, "swish -c --pass clock date", &["UTC"]),
    line(
        0,
        "swish -c --pass network date || echo refused",
        &[
            "could not spawn (clock not passed to this child)",
            "refused",
        ],
    ),
    line(0, "swish -c --pass entropy,clock date", &["UTC"]),
    line(
        0,
        "swish -c --pass installer date || echo refused",
        &["names what the child is passed", "refused"],
    ),
    // **What a child at the root does hold still works.** `wc` is a spawned program reading bytes
    // the child's shell streams in, and `rm` is given a directory the child's caretaker derives,
    // so neither asks the service for an authority of its own. The file is gone afterwards.
    line(0, "echo hello world > scopes/count.txt", &[]),
    line(0, "swish -c 'wc < scopes/count.txt'", &["1 2 12"]),
    // **A slice of its own, named by `memory=<pages>`** (nifeos/nife#4784, J7): the parent asks the
    // spawn service for it, which admits it against the console's ceiling. The 200/600
    // `std_exerciser` pair is one job the child holds itself; a redirection's or pipeline's
    // stages are held from the child's budget too, and meet its line room check (below): at 200
    // the child refuses it for room, 200 less its 46 fixed pages leaving 154, and at 600 it runs.
    // The `wc` line shows the service accepts a slice other than 508; a slice past the ceiling is
    // refused before the request is sent; and one below the least slice is malformed at the prompt.
    line(
        0,
        "swish -c --pass clock,configuration,entropy,memory=200 'std_exerciser one' || echo refused",
        &[
            "std_exerciser needs",
            "an isolated child has 154 for a job",
            "refused",
        ],
    ),
    line(
        0,
        "swish -c --pass clock,configuration,entropy,memory=600 'std_exerciser one'",
        &["args [\"std_exerciser\", \"one\"]"],
    ),
    line(
        0,
        "swish -c --pass memory=600 'wc < scopes/count.txt'",
        &["1 2 12"],
    ),
    line(
        0,
        "swish -c --pass memory=4000000 'echo never' || echo refused",
        &[
            "this session is at its memory ceiling:",
            "4000000 asked",
            "refused",
        ],
    ),
    line(
        0,
        "swish -c --pass memory=143 date || echo refused",
        &["names what the child is passed", "refused"],
    ),
    // **Two sessions, each with its own ceiling** (nifeos/nife#4824, J9): `swish -c` starts a child
    // session whose ceiling is its slice, 508 pages by default, and whose ledger page the service
    // retypes from it. `free` inside the child reads that page: 508 pages of 4 KiB is 2032 KiB,
    // printed after `Yours:` by `write_right`'s twelve-character field, so eight spaces stand
    // between the label and the four digits. The `used` figure is not pinned.
    line(0, "swish -c 'free'", &["Yours:        2032"]),
    // **A line over the child's ceiling is refused before anything is spawned**: the slice less its
    // 46 fixed pages leaves 462 for a job, and `installed/jig`'s image region is more. The page
    // count after `needs ` is the image's and differs by architecture; the room and the sentence
    // are exact. `installed/jig` is seeded on every leg, so the line needs no optional program.
    line(
        0,
        "swish -c 'installed/jig rollback' || echo refused",
        &[
            "refused: installed/jig needs ",
            "an isolated child has 462 for a job; nothing was run",
            "refused",
        ],
    ),
    // **The other session still runs** after the child refused at its own ceiling.
    line(0, "echo console-runs", &["console-runs"]),
    // **A `std` program inside a child** (nifeos/nife#4824, J9): the child shell opens `README.md`
    // from its caretaker and pipes it through `mdr`, a `std` program held from the child's budget,
    // to `wc`. The seed holds `hello world\nhello world\n`; `mdr` reflows it to one line of four
    // words in 26 bytes, its two bytes of indent included, the same rendering `gate.txt` has. At
    // the default 508-page slice the line's held stages need 512 pages (8 pipe, 384 `mdr`, 60 `wc`,
    // 60 relay) and the child has 462 for a line, so it is refused before a file opens; `--pass
    // memory=600` gives it 554 for a line and runs it.
    line(
        0,
        "swish -c 'mdr README.md | wc' || echo refused",
        &[
            "refused: this line's stages need 512 pages and an isolated child has 462 for a line; nothing was run",
            "refused",
        ],
    ),
    line(
        0,
        "swish -c --pass memory=600 'mdr README.md | wc'",
        &["1 4 26"],
    ),
    // **A `2>` pipeline line's regions come back** (nifeos/nife#5393, #5394): the first command goes
    // through `run_pipeline` (a line with a `2>` is not plain), carves 68 pages (8 for the pipe
    // region, 60 for `date`) and retypes no page for a diagnostic endpoint; `mdr`'s line now needs
    // 452 pages (8 pipe, 384 `mdr`, 60 relay) and fits at 462 only if `date`'s 68 pages came back
    // (462 - 68 = 394).
    line(
        0,
        "swish -c --pass clock 'date 2> scopes/e ; mdr README.md'",
        &["UTC", "hello world hello world"],
    ),
    // **A refused stage ends its `2>` stream and gives its region back**: the stage is refused
    // before it is built, so the prompt answers and `mdr`'s line, 452 pages (8 pipe, 384 `mdr`, 60
    // relay), fits at 462 only if `date`'s 68 pages came back (462 - 68 = 394).
    line(
        0,
        "swish -c 'date 2> scopes/f ; mdr README.md'",
        &[
            "could not spawn (clock not passed to this child)",
            "hello world hello world",
        ],
    ),
    // **Three refused held jobs return their regions**: this child has 154 pages for jobs, so three
    // stranded 60-page regions leave no room for `free` (`finish_held`, nifeos/nife#5394).
    line(
        0,
        "swish -c --pass memory=200 'date ; date ; date ; free'",
        &["could not spawn (clock not passed to this child)", "Yours:"],
    ),
    // **A `^C` inside a child leaves the parent's ledger as it was** (nifeos/nife#4824, J9): the
    // console's `free` row before the child and after its `^C` are compared whole by the
    // `interrupted_child_ledger_failure` verdict, so the ceiling, the charge and the free figure
    // all have to come back.
    line(0, CONSOLE_LEDGER_BEFORE, &["child-ledger-before", "Yours:"]),
    line(
        0,
        CHILD_LEDGER_INTERRUPT,
        &["the child shell was torn down and its memory reclaimed"],
    ),
    line(0, CONSOLE_LEDGER_AFTER, &["child-ledger-after", "Yours:"]),
    line(0, "echo gone > scopes/doomed", &[]),
    line(
        0,
        "swish -c 'rm -v scopes/doomed' && ls scopes",
        &["doomed", "count.txt"],
    ),
    line(0, "wc scopes/doomed", &["no such name in this directory"]),
    // **A child that stands below the root cannot grant a directory**: every caretaker the spawn
    // service builds descends from the root it holds, so a name the child means inside its own
    // subtree would resolve in the root's. Refused with the reason, nothing spawned, and the file
    // it named is still there.
    line(0, "echo keep > scopes/victim", &[]),
    line(
        0,
        "cd scopes ; swish -c 'rm victim' || echo failed",
        &[
            "could not spawn (an isolated child below the namespace root cannot grant a directory)",
            "failed",
        ],
    ),
    line(0, "cd /", &[]),
    line(0, "ls scopes", &["victim"]),
];
