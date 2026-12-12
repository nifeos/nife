//! **The scoped block** (milestone 52 (subshells without `fork`), DECISIONS §160 (what a subshell copies)): `scope { commands }` puts back the
//! directory and the bound names its commands changed, on the way out, whether they worked or not.
//! It refuses before it runs what it could not put back, and `( ... )` is a refusal that names the
//! two forms that replaced it.
//!
//! Name: provisional (milestone 52, 2026-10-27 UTC).

use super::*;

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
    // session and a program that declares the console's input (`jig`) are refused for a child
    // before anything is built. The boot shell's own `graphical_terminal` line says there is no
    // display, so this sentence is the child's refusal and not the boot's.
    line(
        0,
        "swish -c graphical_terminal || echo refused",
        &[
            "could not spawn (an isolated child is not given the console's keyboard or a graphical session)",
            "refused",
        ],
    ),
    line(
        0,
        "swish -c 'jig list' || echo refused",
        &[
            "could not spawn (an isolated child is not given the console's keyboard or a graphical session)",
            "refused",
        ],
    ),
    // **A job that faults inside a child is the child's failure** (milestone 52 (subshells without
    // `fork`)): the undertaker reports it to this shell, which relays it to the child, so the child
    // prints the fault and its line fails. An overflowing sleep traps. The prompt answers
    // afterwards, so no fault word is left behind for the next command to read.
    line(
        0,
        "swish -c 'job_sleeper 18446744073709551615 --mem 4' || echo failed",
        &[
            "that command faulted and was killed before it answered",
            "failed",
        ],
    ),
    line(0, "echo next", &["next"]),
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
    // **What a child at the root does hold still works.** `wc` is a spawned program reading bytes
    // the child's shell streams in, and `rm` is given a directory the child's caretaker derives,
    // so neither asks the service for an authority of its own. The file is gone afterwards.
    line(0, "echo hello world > scopes/count.txt", &[]),
    line(0, "swish -c 'wc < scopes/count.txt'", &["1 2 12"]),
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
