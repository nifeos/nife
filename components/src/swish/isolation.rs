//! **The isolated child** (milestone 52 (subshells without `fork`), DECISIONS §160 (what a
//! subshell copies)): `swish -c '<line>'` runs its line in a real child shell process, started by
//! the spawn service with only what this shell derives from what it holds. The child is a session
//! whose ceiling is its slice, and the service retypes the child's ledger page from that slice with
//! the rest of its endowment. The reading is `grant_plan`'s and the routing is `swish::route`'s,
//! both host-tested; this is the running, since the capabilities are this shell's to split and
//! delegate.
//!
//! The parent delegates exactly one capability, the child's slice of this session's ceiling, 448
//! pages unless `--pass memory=<pages>` names another size, and the service derives the rest: the
//! child's sink, its badged spawn and status copies, its result endpoint, and its directory, a
//! caretaker built by descending from the tree root the service holds to the directory this shell
//! stands in. The child therefore holds nothing its parent could not derive, and what it was not
//! given it cannot reach (§160): it holds the service authorities its parent passed with `--pass`
//! and no other, so the service refuses a job of its that declares one not passed.
//!
//! When the child ends, by its status or a `^C`, its slice and its process region are destroyed,
//! and the service sweeps what it kept for the jobs the child held (proposal step 5, fork 4 A of
//! nifeos/nife#4824).
//!
//! # BUGS
//!
//! - A fault the undertaker reports while this shell waits is relayed to the child whoever's job
//!   it was, so a background job of this shell's that faults then is told to the child.
//! - If the child shell itself faults, the undertaker's word arrives after the child's status and
//!   is left on this shell's result endpoint.
//! - The relay is a rendezvous: if the child never reads, this shell waits in it until the child
//!   is reaped and the endpoint is gone.
//! - The wait for the child wakes every ten milliseconds to read the `^C` count, on a timer this
//!   shell arms, until milestone 103 (the interrupt watch stops spinning) has the terminal signal
//!   `^C` itself. A shell with no notification at [`spawn_protocol::SHELL_WAKE_SLOT`], or whose
//!   table was full when the child's region arrived, waits without a bound and `^C` does not
//!   reach the child.
//! - `^Z` does not reach the child: the wait reads only the `^C` count.
//! - The spawn service's refusal of a child's console-input and installer programs has no
//!   virtual-machine test: every verb that declares either is an installer verb, which the child's
//!   own budget check refuses first. Both keep their host test
//!   (`a_child_is_refused_each_owners_console_part_by_name`).
//! - A child cannot isolate again, so a nested child's narrowing (the ruling's "a nested child
//!   narrows further") has nothing to narrow yet; when nesting lands, the service intersects the
//!   grandchild's set with its parent's route's set.
//!
//! Name: provisional (milestone 52).

use super::*;

/// **Run `line` in an isolated child shell**: ask the spawn service for the child's slice, write the
/// line and this shell's standing directory on pages for the service, send the one request, and
/// wait for the child's status on the shared result endpoint.
///
/// The child's status is this command's, as a scoped block's is its last command's. A word that
/// is not a status is skipped: a job of the child's that faulted reports on this same endpoint
/// ([`spawn_protocol::JOB_FAULTED`]), and the service answers this shell for the child itself
/// ([`spawn_protocol::is_shell_child_answer`]), so waiting past the rest cannot hang on a stray
/// word nor take one for the child's.
pub(super) fn isolate(nav: &mut Nav, line: &[u8], pass: spawn_protocol::PassList) {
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
    let Some((args, grant, budget)) = send_request(nav, line, name, pass) else {
        return;
    };
    let answer = wait_for_child(budget);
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
/// of this shell's own tree, with the line and the directory on fresh pages and the child's slice
/// asked of the spawn service. Returns the two pages, which go back once the child has answered, and
/// this shell's copy of the child's slice, or `None` after saying why nothing was sent.
fn send_request(
    nav: &Nav,
    line: &[u8],
    name: &[u8],
    pass: spawn_protocol::PassList,
) -> Option<(Argv, Argv, u64)> {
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
    // **The child's slice**, asked of the spawn service and charged to this session's ceiling
    // (fork 2 A of nifeos/nife#4784). This is the one capability the parent delegates, and the
    // service refuses the request unless the delegated region is exactly the size the request
    // names.
    let Some(budget) = memory_region_split(pass.slice_pages) else {
        out_of_budget();
        print(b"  swish -c: this shell cannot give a child its memory; nothing was run\n");
        release_argv(grant, true);
        release_argv(args, true);
        return None;
    };
    // **Said before the request**, after the last refusal: the child cannot print before it is
    // built, so this line is above everything it says. Only a wait that can see `^C` says it.
    // **The terminal counts `^C` only out of raw mode**, which the prompt's editor is in, so this
    // shell leaves it first, as a held job's watch does ([`leave_raw`]): a `^C` typed after the
    // sentence would otherwise land in the raw queue, which leaving raw mode discards.
    if HOLDS_WAKE.load(core::sync::atomic::Ordering::Relaxed) {
        leave_raw();
        print(b"  running a child shell in the foreground. ^C interrupts it.\n");
    }
    let (w0, w1, w2) = spawn_protocol::request(
        Program::Swish.id(),
        0,
        pass.slice_pages,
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
    send(
        SPAWN,
        spawn_protocol::SHELL_CHILD_ROLE,
        nav.rights,
        pass.authorities,
    );
    // The line's frame, then the grant page's, each READ only.
    user_mode_runtime::send_capability(SPAWN, args.frame, moho_abi::rights::READ, 0);
    capability_delete(args.frame);
    user_mode_runtime::send_capability(SPAWN, grant.frame, moho_abi::rights::READ, 0);
    capability_delete(grant.frame);
    // The child's budget, with every right: the child builds its own jobs from it and delegates
    // pieces onward, as this shell does from its own. Our copy stays until the child has
    // answered, and then destroys the budget with every job the child built from it: the service
    // deletes its copy, and the child's goes with the child, so nothing else would.
    delegate(budget, moho_abi::rights::ALL);
    Some((args, grant, budget))
}

/// **The child's own region, and the label the service knows it by** (nifeos/nife#4774), from the
/// word the service sends it with ([`spawn_protocol::SHELL_CHILD_REGION`]).
#[derive(Clone, Copy)]
struct ChildRegion {
    slot: u64,
    label: u64,
}

/// **Wait for the child's own word, relaying a fault on the way and ending the child on `^C`**,
/// and return it: a `swish::Status` code ([`spawn_protocol::is_shell_child_answer`]). `budget` is
/// this shell's copy of the child's budget, destroyed here whatever happens, once the child is
/// reaped or torn down.
///
/// Only a job the progenitor builds (a redirection, a pipeline stage, a program that answers in a
/// word or runs by its path) reaches the relay; a job the child holds reports its own death to the
/// child. `script/swish-check --fault-relay` gates the relay with a redirected job that traps on
/// purpose: without the relay the child waits for ever and the prompt never comes back.
///
/// **The wait is bounded** (ruled 2026-12-12 (UTC), nifeos/nife#4774): the receive ends every ten
/// milliseconds on the notification bound to this thread ([`spawn_protocol::SHELL_WAKE_SLOT`]),
/// and each wake reads the terminal's `^C` count. One `^C` ends the child at once, as one ends a
/// held job ([`jobs::watch`](super::jobs)): a child shell has no cooperative stop to ask first.
/// Milestone 103 (the interrupt watch stops spinning) is the destination, where the terminal
/// signals the notification on `^C` and this timer goes.
fn wait_for_child(budget: u64) -> u64 {
    // The service sends the child's result endpoint once the child starts (`SHELL_CHILD_STARTED`)
    // and then the child's region (`SHELL_CHILD_REGION`). A fault the undertaker reports here
    // meanwhile, most likely the child's job's, is sent on to it, so the child prints the fault
    // and its line fails. Anything else is not the child's answer and is passed over; a
    // capability on any other word is not kept.
    let wake = wake_timer();
    let base = CONSUMED.load(core::sync::atomic::Ordering::Relaxed);
    let mut relay = None;
    let mut child: Option<ChildRegion> = None;
    let mut interrupted = false;
    let mut ended = false;
    let mut seen = base;
    let mut region_bare = false;
    let refusals = TABLE_REFUSALS.load(core::sync::atomic::Ordering::Relaxed);
    let mut budget = Some(budget);
    let answer = loop {
        let Some((w0, carried)) = receive_within_a_beat(wake) else {
            // A beat ended. A `^C` since the prompt asks for the child's end, which needs its
            // region; one that came first is acted on as soon as the region does. A further `^C`
            // says what the wait is still waiting for (nifeos/nife#4780's merge groups, where the
            // prompt never came back after the first).
            if intr_count() != seen {
                seen = intr_count();
                if !interrupted {
                    interrupted = true;
                    failed();
                    match child {
                        Some(_) => print(b"  ^C: tearing the child shell down.\n"),
                        None => print(b"  ^C: the child shell will be torn down as it starts.\n"),
                    }
                } else {
                    print(still_waiting(relay.is_some(), ended));
                    if region_bare {
                        print(b"  the child's region word came without its capability.\n");
                    }
                    if TABLE_REFUSALS.load(core::sync::atomic::Ordering::Relaxed) != refusals {
                        print(b"  this shell's capability table refused a delivery while it waited.\n");
                    }
                }
            }
            if interrupted && let Some(c) = child.take() {
                ended = true;
                end_child(c, &mut budget);
            }
            continue;
        };
        if carried != moho_abi::rendezvous::NO_CAPABILITY {
            if w0 == spawn_protocol::SHELL_CHILD_STARTED && relay.is_none() {
                relay = Some(carried);
                continue;
            }
            if let (Some(label), None) = (spawn_protocol::shell_child_region_label(w0), child) {
                child = Some(ChildRegion {
                    slot: carried,
                    label,
                });
                if interrupted && let Some(c) = child.take() {
                    ended = true;
                    end_child(c, &mut budget);
                }
                continue;
            }
            capability_delete(carried);
        } else if spawn_protocol::shell_child_region_label(w0).is_some() {
            region_bare = true;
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
    // **The child is reaped by now** (nifeos/nife#4785): the service answers only at the reap,
    // which took the child's own region back, so its copy just goes. The budget is this shell's
    // to destroy, with anything a job of the child's left in it; nothing else ever would.
    if let Some(c) = child {
        capability_delete(c.slot);
    }
    if let Some(b) = budget {
        reclaim_budget(b);
    }
    // The `^C` this wait acted on, and any typed after, do not reach the next job's watch.
    if interrupted {
        CONSUMED.store(intr_count(), core::sync::atomic::Ordering::Relaxed);
    }
    answer
}

/// **How many deliveries this shell's capability table has refused** to a child wait
/// ([`receive_within_a_beat`]), so a further `^C` can say whether one did while it waited.
static TABLE_REFUSALS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// **What a wait already interrupted is still waiting for**, printed on each further `^C`: the
/// service's first word (the child is still being built), the child's region (it started, and the
/// region has not come), or the service's answer to the release (the child is torn down). A wait
/// that prints none of these is not receiving at all.
fn still_waiting(started: bool, ended: bool) -> &'static [u8] {
    match (started, ended) {
        (_, true) => {
            b"  ^C again: the child shell is torn down; waiting for the spawn service's word.\n"
        }
        (true, false) => b"  ^C again: the child shell started; waiting for its region.\n",
        (false, false) => b"  ^C again: the spawn service has not started the child shell yet.\n",
    }
}

/// **The timer and the bound notification the wait for a child beats on**, or `None` when this
/// shell holds no bound notification or cannot make a timer, in which case the wait has no bound.
fn wake_timer() -> Option<(u64, u64)> {
    if !HOLDS_WAKE.load(core::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    watch_timer().map(|timer| (timer, spawn_protocol::SHELL_WAKE_SLOT))
}

/// **Receive one message on [`RESULT`] within a beat**: its word and the capability it carried
/// ([`moho_abi::rendezvous::NO_CAPABILITY`] for none), or `None` when the beat ended first. The
/// pattern `boot_self_test`'s `receive_within` follows: drain the notification, arm the timer on
/// it, receive, then cancel and drain again, so no signal is left to end some later receive of this
/// shell's. With no `wake`, or a timer that will not arm, the receive has no bound.
fn receive_within_a_beat(wake: Option<(u64, u64)>) -> Option<(u64, u64)> {
    let armed = wake.filter(|&(timer, notification)| {
        let _ = user_mode_runtime::notification_poll(notification);
        user_mode_runtime::timer_arm(timer, watch_beat_deadline(), notification, 1) >= 0
    });
    let got = match user_mode_runtime::receive_capability_message(RESULT) {
        user_mode_runtime::Received::Notification(_) => None,
        // A full table refuses the delivery and leaves the message queued. A plain receive takes
        // it without the capability, and the child runs with no relay or region. No word the
        // service sends this shell here has the error's value.
        user_mode_runtime::Received::Message(m)
            if m.w0 == moho_abi::Error::TableFull as i64 as u64 =>
        {
            TABLE_REFUSALS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            match receive_message(RESULT) {
                user_mode_runtime::Received::Notification(_) => None,
                user_mode_runtime::Received::Message(m) => {
                    Some((m.w0, moho_abi::rendezvous::NO_CAPABILITY))
                }
            }
        }
        user_mode_runtime::Received::Message(m) => match m.delivered {
            user_mode_runtime::Delivered::Delegation(slot) => Some((m.w0, slot)),
            _ => Some((m.w0, moho_abi::rendezvous::NO_CAPABILITY)),
        },
    };
    if let Some((timer, notification)) = armed {
        let _ = user_mode_runtime::timer_cancel(timer);
        let _ = user_mode_runtime::notification_poll(notification);
    }
    got
}

/// **End the child shell on `^C`** (ruled 2026-12-12 (UTC), nifeos/nife#4774): reclaim its region,
/// which force-kills it silently, then its budget with every job it built there, then release its
/// label, which the spawn service answers [`spawn_protocol::SHELL_CHILD_FAILED`] for, the word
/// this wait is parked on, and whose reap also sweeps what the service filed for the jobs the
/// child held (proposal step 5, fork 4 A). The release goes only once the region is back, as a held
/// job's does ([`held::collect`](super::held)): a child still there could still use what the label
/// holds.
fn end_child(c: ChildRegion, budget: &mut Option<u64>) {
    let back = reclaim_subtree(c.slot);
    capability_delete(c.slot);
    if !back {
        print(b"  teardown refused: the child shell is still there\n");
        return;
    }
    if let Some(b) = budget.take() {
        reclaim_budget(b);
    }
    let (w0, w1, w2) = spawn_protocol::release(c.label);
    send(SPAWN, w0, w1, w2);
    print(b"  the child shell was torn down and its memory reclaimed.\n");
}

/// **Destroy the child's budget and everything built from it, then delete this shell's copy**
/// (nifeos/nife#4785). Only once the child cannot run: its heap and image tables live there.
fn reclaim_budget(budget: u64) {
    if !reclaim_subtree(budget) {
        print(b"  the child's jobs could not all be torn down; their memory stays spent\n");
    }
    capability_delete(budget);
}
