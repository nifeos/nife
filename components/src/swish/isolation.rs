//! **The isolated child** (milestone 52 (subshells without `fork`), DECISIONS §160 (what a subshell
//! copies)): `swish -c
//! '<line>'` runs its line in a real child shell process, started by the spawn service with only
//! what this shell derives from what it holds. The reading is `grant_plan`'s and the routing is
//! `swish::route`'s, both host-tested; this is the running, since the capabilities are this
//! shell's to split and delegate.
//!
//! The parent delegates exactly one capability, the child's budget split off its own, and the
//! service derives the rest: the child's sink, its badged spawn and status copies, its result
//! endpoint, and its directory, a caretaker built by descending from the tree root the service
//! holds to the directory this shell stands in. The child therefore holds nothing its parent
//! could not derive, and what it was not given it cannot reach (§160): it holds the service
//! authorities its parent passed with `--pass` and no other, so the service refuses a job of its
//! that declares one not passed (ruled 2026-12-12 (UTC)).
//!
//! # BUGS
//!
//! - A fault the undertaker reports while this shell waits is relayed to the child whoever's job
//!   it was, so a background job of this shell's that faults then is told to the child.
//! - If the child shell itself faults, the undertaker's word arrives after the child's status and
//!   is left on this shell's result endpoint.
//! - The relay is a rendezvous: if the child never reads, this shell waits in it until the child
//!   is reaped and the endpoint is gone.
//! - `^C` does not reach the child: this shell waits in a blocking receive and nothing wakes it on
//!   the interrupt count, so a child that never ends holds the prompt (nifeos/nife#4774).
//! - A program with `^C` handling does not start in a child: the child's shell refuses it at
//!   `start_supervised` with "this shell's memory budget is exhausted; nothing left to grant",
//!   cause not yet measured, so the service's refusal of a child's console-input program has no
//!   virtual-machine test (nifeos/nife#4773).
//! - A child cannot isolate again, so a nested child's narrowing (the ruling's "a nested child
//!   narrows further") has nothing to narrow yet; when nesting lands, the service intersects the
//!   grandchild's set with its parent's route's set.
//!
//! Name: provisional (milestone 52).

use super::*;

/// **Run `line` in an isolated child shell**: split the child's budget off this shell's, write the
/// line and this shell's standing directory on pages for the service, send the one request, and
/// wait for the child's status on the shared result endpoint.
///
/// The child's status is this command's, as a scoped block's is its last command's. A word that
/// is not a status is skipped: a job of the child's that faulted reports on this same endpoint
/// ([`spawn_protocol::JOB_FAULTED`]), and the service answers this shell for the child itself
/// ([`spawn_protocol::is_shell_child_answer`]), so waiting past the rest cannot hang on a stray
/// word nor take one for the child's.
pub(super) fn isolate(nav: &mut Nav, line: &[u8], passed: u64) {
    // **A child cannot isolate again.** Only this process's parent waits for a child's status, and
    // a grandchild's service would answer its parent, which has already ended its line and
    // reported. Refused here, with the sentence the child itself prints.
    if super::entry::IS_CHILD.load(core::sync::atomic::Ordering::Relaxed) {
        refused();
        print(b"  swish -c: an isolated child cannot isolate again; nothing was run\n");
        return;
    }
    if nav.dir.is_none() {
        say(Say::NoDirectory);
        return;
    }
    // **The directory the child stands in**, as a name the service's caretaker descends to: empty at
    // this shell's root, one component one level down. Deeper than that is a chain of caretakers,
    // which the service does not build for a child either, and a standing directory in the mounted
    // tree is in a tree the service's caretaker does not descend from, so both are refused here
    // with nothing spawned.
    let cwd = nav.holds.working_directory();
    if nav.holds.serving_tree(&cwd).0 != grant_navigation::GrantSide::Own {
        refused();
        print(b"  swish -c: this shell stands in the mounted tree, and a child is given a directory in this shell's own tree\n");
        return;
    }
    let name: &[u8] = match cwd.depth() {
        0 => b"",
        1 => cwd.component(0).unwrap_or_default(),
        _ => {
            refused();
            print(b"  swish -c: this shell stands more than one level down, and a child is given one directory\n");
            return;
        }
    };
    let Some((args, grant)) = send_request(nav, line, name, passed) else {
        return;
    };
    let answer = wait_for_child();
    // The pages were carved args, then grant, so they go back in that reverse order.
    release_argv(grant, false);
    release_argv(args, false);
    match Status::from_code(answer) {
        Status::Ran => {}
        Status::Failed => failed(),
        Status::Refused => refused(),
    }
}

/// **Send the spawn service the request for a child shell running `line`** in the directory `name`
/// of this shell's own tree, with the line and the directory on fresh pages and the child's budget
/// split off this shell's. Returns the two pages, which go back once the child has answered, or
/// `None` after saying why nothing was sent.
fn send_request(nav: &Nav, line: &[u8], name: &[u8], passed: u64) -> Option<(Argv, Argv)> {
    // **The line, as the one argument the child reads** (`moho_abi::program_argument`), on a fresh
    // page this shell writes through its argv window. Refused whole if the line does not fit one
    // page, which the prompt's own line bound already rules out.
    let Some(args) = fresh_page(ARGV_VA) else {
        out_of_budget();
        return None;
    };
    // SAFETY: `ARGV_VA` is one page this shell just mapped read/write and fresh, and nothing else
    // reaches it until the frame is sent; the borrow ends before this function returns.
    let page = unsafe { &mut *(ARGV_VA as *mut [u8; moho_abi::program_argument::PAGE_BYTES]) };
    let mut builder = moho_abi::program_argument::PageBuilder::new(page);
    if builder.push(line).is_err() || builder.finish().is_err() {
        refused();
        print(b"  swish -c: that line is longer than a child's argument page carries\n");
        release_argv(args, true);
        return None;
    }
    // **This shell's standing directory, on the grant page** the service builds the child's
    // caretaker from: the name, and no set of names, since the child stands in the directory
    // itself rather than being handed named entries of it.
    let Some(grant) = name_page(name) else {
        out_of_budget();
        release_argv(args, true);
        return None;
    };
    // **The child's budget**, split off this shell's own untyped. This is the one capability the
    // parent delegates, and the service refuses the request unless it is exactly this many pages.
    let Some(budget) = memory_region_split(spawn_protocol::SHELL_CHILD_BUDGET_PAGES) else {
        failed();
        print(b"  swish -c: this shell cannot give a child its memory; nothing was run\n");
        release_argv(grant, true);
        release_argv(args, true);
        return None;
    };
    let (w0, w1, w2) = spawn_protocol::request(
        Program::Swish.id(),
        0,
        spawn_protocol::SHELL_CHILD_BUDGET_PAGES,
        spawn_protocol::Wiring {
            directory_grant: true,
            program_arguments: true,
            shell_child: true,
            ..spawn_protocol::Wiring::default()
        },
    );
    send(SPAWN, w0, w1, w2);
    // **The grant's two data messages, before any delegation**, as for every directory grant: the
    // caretaker's words carry this shell's directory rights (the child stands in the directory
    // with no more rights than its parent holds there), and the child's words name its role, which
    // the service forwards with those same rights.
    let caretaker = (
        0,
        0,
        caretaker_start_conventions::grant::specification(0, nav.rights),
    );
    send(SPAWN, caretaker.0, caretaker.1, caretaker.2);
    send(SPAWN, spawn_protocol::SHELL_CHILD_ROLE, nav.rights, passed);
    // The line's frame, then the grant page's, each READ only.
    user_mode_runtime::send_capability(SPAWN, args.frame, moho_abi::rights::READ, 0);
    capability_delete(args.frame);
    user_mode_runtime::send_capability(SPAWN, grant.frame, moho_abi::rights::READ, 0);
    capability_delete(grant.frame);
    // The child's budget, with every right: the child builds its own jobs from it and delegates
    // pieces onward, as this shell does from its own. Our slot goes now; the region is the child's.
    delegate(budget, moho_abi::rights::ALL);
    capability_delete(budget);
    Some((args, grant))
}

/// **Wait for the child's own word, relaying a fault on the way**, and return it: a
/// `swish::Status` code ([`spawn_protocol::is_shell_child_answer`]). Only a job the progenitor
/// builds (a redirection, a pipeline stage, a program that answers in a word or runs by its path)
/// reaches the relay; a job the child holds reports its own death to the child.
/// `script/swish-check --fault-relay` gates the relay with a redirected job that traps on purpose:
/// without the relay the child waits for ever and the prompt never comes back.
fn wait_for_child() -> u64 {
    // The service sends the child's result endpoint once the child starts (`SHELL_CHILD_STARTED`),
    // and a fault the undertaker reports here meanwhile, most likely the child's job's, is sent on
    // to it, so the child prints the fault and its line fails. Anything else is not the child's
    // answer and is passed over; a capability on any other word is not kept.
    let mut relay = None;
    let answer = loop {
        let (w0, carried) = if relay.is_none() {
            let (w0, carried, _) = user_mode_runtime::receive_capability(RESULT);
            // A full table refuses the delivery and leaves the message queued. A plain receive
            // takes it without the capability, and the child runs with no relay. No word the
            // service sends this shell here has the error's value.
            if w0 == moho_abi::Error::TableFull as i64 as u64 {
                (receive(RESULT).0, moho_abi::rendezvous::NO_CAPABILITY)
            } else {
                (w0, carried)
            }
        } else {
            (receive(RESULT).0, moho_abi::rendezvous::NO_CAPABILITY)
        };
        if carried != moho_abi::rendezvous::NO_CAPABILITY {
            if w0 == spawn_protocol::SHELL_CHILD_STARTED && relay.is_none() {
                relay = Some(carried);
                continue;
            }
            capability_delete(carried);
        }
        if spawn_protocol::is_shell_child_answer(w0) {
            break w0;
        }
        if let (true, Some(child)) = (w0 == spawn_protocol::JOB_FAULTED, relay) {
            send(child, spawn_protocol::JOB_FAULTED, 0, 0);
        }
    };
    if let Some(child) = relay {
        capability_delete(child);
    }
    answer
}
