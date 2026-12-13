//! **The entry point and the prompt**: the roles this program is spawned in, `_start`'s dispatch
//! over them, and the interactive loop.
//!
//! Name: provisional (lane maintainer/split-parents-to-zero, 2026-10-13 UTC).

use super::*;

/// **The navigating witness** (milestone 47): no terminal, a directory capability at slot 0, and a
/// report rendezvous at slot 1. It runs the same builtins this file's prompt runs and reports a
/// bitmap; see [`navigate`].
pub(super) const ROLE_NAVIGATE: u64 = 1;

/// **The globbing witness** (milestone 47's globbing lane): the same wiring as [`ROLE_NAVIGATE`],
/// pointed at the fixture's `globset`, running `echo` and the grant planner over one pattern and
/// reporting whether they agree. See [`globbing`].
pub(super) const ROLE_GLOB: u64 = 2;

/// **The pipeline witness** (milestone 50): the interactive wiring minus the keyboard. It holds a
/// terminal it writes to, a spawn channel, a result channel and a budget, and it types a fixed
/// script of command lines through the same [`dispatch`] the prompt uses. See [`piping`].
pub(super) const ROLE_PIPELINE: u64 = 3;

/// **The redirection witness** (milestone 50): [`ROLE_PIPELINE`]'s wiring plus a directory
/// capability at [`DIR_TERMINAL`], which is the endowment `>` and `<` need and the one the
/// interactive boot grants. It types a fixed script through the same [`dispatch`] the prompt uses.
/// See [`redirecting`].
pub(super) const ROLE_REDIRECT: u64 = 4;

/// **The timing witness** (milestone 86): [`ROLE_PIPELINE`]'s wiring plus, in the wiring that has
/// one, a clock page at the slot `x2` names. It types a fixed script through the same [`dispatch`]
/// the prompt uses, and the same script is run three times against three clock states, which is what
/// makes the refusals assertions rather than unreachable branches. See [`timing`].
pub(super) const ROLE_TIMING: u64 = 5;

/// **The two-tree witness** (milestone 154): no terminal, grant `a` at slot 0, grant `b` at slot 1
/// and a report rendezvous at slot 2, which is `fs_service::start_granted_two_dirs`' wiring. It
/// runs the prompt's own builtins across both trees and reports a bitmap; see [`two_trees`].
/// Provisional name.
pub(super) const ROLE_TWO_TREES: u64 = 6;

/// **The isolated child shell** (milestone 52 (subshells without `fork`), DECISIONS §160 (what a
/// subshell copies)): no terminal and no prompt, a byte
/// sink at slot 0, its own spawn, result, budget, directory and status slots
/// ([`spawn_protocol::SHELL_CHILD_SLOTS`]), and one command line on its argument page to run and
/// report. The number is the spawn protocol's ([`spawn_protocol::SHELL_CHILD_ROLE`]), which the
/// service also reads when it starts this program.
pub(super) const ROLE_CHILD: u64 = spawn_protocol::SHELL_CHILD_ROLE;

/// **Whether this process is an isolated child** (milestone 52), set once when it is started in
/// [`ROLE_CHILD`] and read where a line would isolate again: a child cannot isolate, so its
/// `swish -c` is a refusal it prints itself rather than a second child nobody is waiting for.
pub(super) static IS_CHILD: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// **Whether this shell asks the spawn service for each region it splits** rather than carving it
/// from slot 3: set once, in the `_ => interactive(arg)` arm, before `interactive` runs, as
/// [`IS_CHILD`] is. Every other role keeps splitting from its own budget.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-job-regions.
pub(super) static ASKS_FOR_REGIONS: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

user_mode_runtime::program_entry!(start);

/// **The heads of this system's boot lines**, of which the shell prints the banner; the kernel and
/// `serial_console` build the same heads from the same name.
///
/// Name: provisional.
const HEADS: boot_ladder::Heads<'static> = boot_ladder::Heads::new("nife");

/// **What `arg1` carries into every role that holds a directory**: the `moho_abi::file_system::directory`
/// rights that capability was granted, 0 for none. Told rather than asked, because nothing on that
/// wire reports what a handle carries and `OPENDIR` refuses a request wider than the parent, so a
/// guess of `directory::rights::ALL` could not `cd` (nifeos/record:notes/shell-navigation.md). **`x2` carries the clock slot**
/// (milestone 86 (`time`: the shell times a command)), or [`NO_CLOCK`]: the slot moves with what
/// else the boot granted, and a probe of the wrong number would map some other object as a clock.
/// See [`CLOCK_SLOT`].
fn start(role: u64, arg: u64, clock: u64) -> ! {
    CLOCK_SLOT.store(clock, core::sync::atomic::Ordering::Relaxed);
    // Probed here and nowhere later: see [`HOLDS_RUN_UNVOUCHED`].
    HOLDS_RUN_UNVOUCHED.store(
        user_mode_runtime::is_granted(spawn_protocol::RUN_UNVOUCHED_SLOT),
        core::sync::atomic::Ordering::Relaxed,
    );
    HOLDS_CONFIG.store(
        user_mode_runtime::is_granted(moho_abi::grant::SHELL_CONFIGURATION_SLOT),
        core::sync::atomic::Ordering::Relaxed,
    );
    HOLDS_MOUNTED_TREE.store(
        user_mode_runtime::is_granted(spawn_protocol::MOUNTED_TREE_SLOT),
        core::sync::atomic::Ordering::Relaxed,
    );
    HOLDS_WAKE.store(
        user_mode_runtime::is_granted(spawn_protocol::SHELL_WAKE_SLOT),
        core::sync::atomic::Ordering::Relaxed,
    );
    // The session ledger page's slot, which is the role's: an isolated child's table is laid out
    // from 0 by `SHELL_CHILD_SLOTS`, the boot shell's has the named slot. See [`HOLDS_LEDGER_PAGE`].
    let ledger_slot = if role == ROLE_CHILD {
        spawn_protocol::SHELL_CHILD_SLOTS.ledger
    } else {
        spawn_protocol::ledger_page::SHELL_SLOT
    };
    HOLDS_LEDGER_PAGE.store(
        if user_mode_runtime::is_granted(ledger_slot) {
            ledger_slot
        } else {
            NO_LEDGER_PAGE
        },
        core::sync::atomic::Ordering::Relaxed,
    );
    // After the probes, which must see the table as its builder left it. The two witness roles
    // hold no budget at slot 3.
    if !matches!(role, ROLE_NAVIGATE | ROLE_GLOB) {
        initialize_heap();
    }
    // Probed here too: see [`HOLDS_MACHINE_PAGE`].
    HOLDS_MACHINE_PAGE.store(
        user_mode_runtime::is_granted(spawn_protocol::MACHINE_PAGE_SLOT),
        core::sync::atomic::Ordering::Relaxed,
    );
    match role {
        ROLE_NAVIGATE => navigate(arg),
        ROLE_GLOB => globbing(arg),
        ROLE_PIPELINE => piping(),
        ROLE_REDIRECT => redirecting(arg),
        ROLE_TIMING => timing(),
        ROLE_TWO_TREES => two_trees(arg),
        ROLE_CHILD => {
            IS_CHILD.store(true, core::sync::atomic::Ordering::Relaxed);
            child_shell(arg)
        }
        _ => {
            ASKS_FOR_REGIONS.store(true, core::sync::atomic::Ordering::Relaxed);
            interactive(arg)
        }
    }
}

/// The interactive prompt, role 0: a terminal at slot 0, a spawn channel, a result channel and a
/// budget. `crates/system_initializer` starts this program with `(0, fs_rights, clock_slot)`, and
/// any unrecognized role falls through here, because this program's failure mode should be a
/// prompt. `rights` is the [`_start`] convention: the `moho_abi::file_system::directory` rights of the
/// directory capability at [`DIR_TERMINAL`], or 0 for a boot that wired no filesystem.
pub(super) fn interactive(rights: u64) -> ! {
    // **The line that says userspace is up**, and it is the top rung of milestone 268's boot
    // ladder: a default boot ends at this prompt rather than at a halt, so this is the sentence a
    // watcher reads to learn that the boot finished. Its head comes from `boot_ladder`
    // rather than from a literal here, because `crates/serial_console` matches it and AGENTS.md
    // rule 7 says two binaries agreeing on a string means a crate.
    for part in HEADS.shell_banner().parts() {
        print(part.as_bytes());
    }
    print(b". naming a resource in a command IS granting it.\n");
    print(b"commands: help, echo <text>, caps [command], time <command>, xargs <command>,\n");
    print(b"          cd, pwd, ls, mkdir, touch, apropos <word>, rm, wc, mdr, <prog> [--mem N] [arg]\n");
    print(b"          and the operators  >  >>  <  |\n");
    print(b"          'quote a whole word'   and   ;  &&  ||   with  echo $?  for the status\n");

    // Whether the navigation builtins and the redirection operators have anything to name is
    // decided here, by one capability. A boot that wired no FS service starts this program with
    // `rights = 0` and every one of them answers "this shell holds no directory capability".
    let mut nav = if rights == 0 {
        Nav::empty()
    } else {
        Nav::rooted_at(DIR_TERMINAL, rights)
    };
    // **The second mounted tree, when the progenitor placed one** (milestone 834 (ioping on nife and Linux)): the disk tree,
    // at `/disk`. It shares the first tree's page, so it needs nothing mapped of its own.
    if rights != 0 && HOLDS_MOUNTED_TREE.load(core::sync::atomic::Ordering::Relaxed) {
        let mut mount = grant_navigation::DirectoryPath::root();
        // The mount's name is a constant single component, so this descent cannot be refused.
        let named = mount.descend(spawn_protocol::MOUNTED_TREE_NAME);
        debug_assert!(named.is_ok(), "the mount's name is one nameable component");
        nav.holds
            .set_mounted(grant_plan::MountedTree::mounted_at(mount));
        nav.second = Some(Tree {
            slot: spawn_protocol::MOUNTED_TREE_SLOT,
            rights: spawn_protocol::MOUNTED_TREE_RIGHTS,
        });
    }
    let mut line = [0u8; 128];
    loop {
        let (n, flags) = edit_line(&mut nav, b"$ ", &mut line);
        if proto::ReplyFlags::from(flags).contains(proto::ReplyFlags::INTERRUPTED) {
            // ^C at the prompt: the terminal discarded the line. Account for this interrupt so it
            // does not leak into the next job's watch, then come back for the next line.
            CONSUMED.store(intr_count(), core::sync::atomic::Ordering::Relaxed);
            continue;
        }
        if proto::ReplyFlags::from(flags).contains(proto::ReplyFlags::EOF) {
            // ^D on an empty line. This shell is the session; there is nowhere to exit to.
            print(b"  (end of input; this shell has nowhere to exit to)\n");
            continue;
        }
        dispatch_line(&mut nav, &line[..n]);
    }
}

/// **An isolated child shell** (milestone 52, DECISIONS §160): the program `swish -c '<line>'`
/// starts. It holds no terminal, so everything it prints goes to the sink adapter at slot 0
/// ([`SINK_MODE`]), and it holds no clock slot, so `date` and `uptime` are told the service's
/// clock when it spawns them rather than this shell's. It runs the one line on its argument page
/// ([`spawn_protocol::SHELL_ARGUMENTS_PAGE`]) through the same [`dispatch_line`] the prompt uses,
/// then sends that line's status on its status slot and ends its stream. `rights` is the directory
/// rights its caretaker carries, told at `START` as in every other role, and its directory is that
/// caretaker at [`DIR_TERMINAL`], so the parent's standing directory is this child's `/`.
pub(super) fn child_shell(rights: u64) -> ! {
    SINK_MODE.store(true, core::sync::atomic::Ordering::Relaxed);
    // SAFETY: the spawn service maps the argument page read-only at SHELL_ARGUMENTS_PAGE before
    // this child runs, and nothing unmaps it in this process.
    let page = unsafe {
        &*(spawn_protocol::SHELL_ARGUMENTS_PAGE
            as *const [u8; moho_abi::program_argument::PAGE_BYTES])
    };
    let Some(line) = moho_abi::program_argument::ArgumentPage::parse(page)
        .ok()
        .and_then(|args| args.first())
    else {
        refused();
        print(b"  swish -c: no command line was given to this child\n");
        child_finish(Status::Refused);
    };
    let mut nav = Nav::rooted_at(DIR_TERMINAL, rights);
    // **A trailing `&` is refused before anything runs.** A background job here would be held in
    // this child's region and budget, both of which die with it, so the job would stop mid-run
    // when the child ends its line. The parent's prompt would keep it and wait on `wait`; a child
    // has no later line to wait on, so it refuses rather than stranding one.
    if sequence::background(line).is_some() {
        refused();
        print(b"  swish -c: a background job does not survive a child shell; nothing was run\n");
        child_finish(Status::Refused);
    }
    dispatch_line(&mut nav, line);
    child_finish(last());
}

/// **End an isolated child**: the sink's end of stream, then its status on the status slot, then
/// exit. The end of stream goes first because its `SEND` completes only when the sink's caretaker
/// has finished printing everything sent before it: the caretaker is one thread, and it prints a
/// message in full before it receives the next. A `SEND` of the child's own line completes when the
/// caretaker *receives* it, not when the bytes are on the screen, so the status cannot go first,
/// since the parent prints its prompt the moment the status reaches it and that prompt could land in
/// the middle of the child's last line. The end of stream prints nothing, so the caretaker always
/// receives it, and only then may the parent print. The status reaches the parent by way of the
/// spawn service, not through the sink. A child that faults sends neither, and the service answers
/// the parent for it ([`spawn_protocol::SHELL_CHILD_FAILED`]).
fn child_finish(status: Status) -> ! {
    send(
        spawn_protocol::SHELL_CHILD_SLOTS.sink,
        moho_abi::byte_sink::end_of_stream(),
        0,
        0,
    );
    send(
        spawn_protocol::SHELL_CHILD_SLOTS.status,
        status.code(),
        0,
        0,
    );
    exit();
}
