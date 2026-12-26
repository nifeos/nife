//! **The isolated child shell, built by the spawn service** (milestone 52 (subshells without
//! `fork`), DECISIONS §160 (what a subshell copies)): the one request this service answers from no
//! manifest, because what `swish -c`'s child holds is derived from what its parent holds rather
//! than planned from a table.
//!
//! A child file of [`spawn_loop`](crate::spawn_loop), not a child module of its own, for the reason
//! that module's header gives: it is one request's answer, reached from that module's `answer`.
//! Everything it builds is placed slot for slot by
//! [`spawn_protocol::SHELL_CHILD_SLOTS`], so this file and the child's own reading of them are the
//! whole endowment.
//!
//! # BUGS
//!
//! - The child's process region is charged to the console's ceiling, and a `free` before and after
//!   a child sees the same parent ledger, the pages having been returned: neither reading tells
//!   that charge from a held job's region.
//!
//! Name: provisional (milestone 52's lane, 2026-12-11 UTC).

use super::*;

impl Service<'_> {
    /// **Build and start the isolated child shell `swish -c` asks for** (milestone 52, DECISIONS
    /// §160 (what a subshell copies)), and answer its parent nothing: the child's own status is the
    /// parent's answer, sent at the child's reap ([`SpawnEndpoint::reaped`]), and a child reaped
    /// without one is answered [`spawn_protocol::SHELL_CHILD_FAILED`].
    ///
    /// The child is built from this service's holdings, not from a manifest: its directory is a
    /// caretaker descended from the tree root to the directory its parent stood in, its result
    /// endpoint is minted from its own region and kept here, and its badged spawn and status copies
    /// are how this service tells its requests and its last word from the boot shell's. The one
    /// capability its parent delegated is the untyped it builds its own jobs from, so the child
    /// holds nothing its parent could not derive (§160).
    ///
    /// A request of any other shape is answered [`spawn_protocol::SHELL_CHILD_FAILED`] with nothing
    /// built: `swish::isolation` sends the one shape, and a child that is not exactly it would hold
    /// authority its parent did not intend. Every refusal is said on the terminal's sink first
    /// ([`say_refusal`](Service::say_refusal)), because the service is the only one that knows why
    /// and the parent reports the failure without a reason of its own.
    pub(super) fn spawn_shell_child(&mut self, request: &Request) {
        // Read one field at a time rather than destructuring `Channels`: the values are the same,
        // and this way the names below say what each one is.
        let terminal_sink = self.c.term_sink;
        let files = self.c.fs;
        let Request { wiring, .. } = *request;
        let (Some(program), Some(words)) = (
            self.progs[Program::Swish.id() as usize].as_ref(),
            request.grant,
        ) else {
            self.refuse_shell_child(request, NOT_A_CHILD_REQUEST);
            return;
        };
        // **Only the boot shell isolates**, and only with this request: its role word, its slice's
        // size, a directory and a line, and in the third word the authorities its parent passed.
        // The memory word is the slice's size, and the delegated region must be exactly that size.
        // Nothing else may ride along, since what the child holds is written here and not planned
        // from what the request asked for. A delegated region of 144 pages or more is one
        // `grant_region` split from the console's arena and charged to its ceiling: the boot shell
        // is the one unbadged holder of this endpoint, every other region the service hands it is
        // sent without `GRANT`, and its own budget is 32 pages, so a change to what the boot shell
        // holds must keep that true.
        let shaped = request.badge == 0
            && request.prog == Some(Program::Swish)
            && !wiring.interruptible
            && !wiring.held
            && !wiring.sink
            && !wiring.source
            && !wiring.screen
            && !wiring.graphics
            && !wiring.image
            && !wiring.machine
            && !wiring.ledger
            && wiring.directory_grant
            && wiring.program_arguments
            && words.1.0 == spawn_protocol::SHELL_CHILD_ROLE
            && words.1.2 & !spawn_protocol::ALL_PASSABLE == 0
            && request.delegated.budget.is_some_and(|b| {
                spawn_protocol::is_isolated_child_slice(request.mem_pages, region_size_pages(b))
            })
            && request.args_seen.is_some()
            && request.grant_seen.is_some()
            && terminal_sink.is_some()
            && files.is_some()
            && self.spawn.has_child_room();
        if !shaped {
            self.refuse_shell_child(request, NOT_A_CHILD_REQUEST);
            return;
        }
        // **The route is reserved before anything is built**, so a child that starts is always one
        // this service can answer for. `fill_child` gives it the result endpoint below.
        let label = self.spawn.label();
        let below_root = request
            .grant_seen
            .and_then(ShellGrant::read)
            .is_some_and(|p| !p.name().is_empty());
        // The room was checked above and only a reap takes an entry, so this cannot fail; a
        // `false` here is answered rather than asserted, because a trap would take the prompt down.
        // The boot shell holds every passable authority, so the set it sends is the child's set; a
        // nested parent would be intersected here.
        if !self.spawn.hold_child(
            label,
            (request.answer, request.badge),
            below_root,
            words.1.2,
        ) {
            self.refuse_shell_child(request, NO_ROOM_FOR_A_SHELL);
            return;
        }
        // **The reason before the answer**, always: the parent reads the status and moves on, so a
        // line written after it could land under the next prompt.
        let give_up = |service: &mut Self, region: Option<u64>, why: &[u8]| {
            service.say_refusal(why);
            service.spawn.forget_child(label);
            if let Some(r) = region {
                reclaim(r);
            }
        };
        // **The child's process region, from the console's arena** (fork 2 A of nifeos/nife#4784):
        // outside the slice, and charged to the console's ceiling before it is split.
        let Some(region) = self.child_region_from_arena(program, label) else {
            return;
        };
        // **The child's result endpoint, minted from its own region.** The service keeps the
        // capability; the child's slot 2 is a `READ` copy of it, so a job the child runs answers
        // here and only the child can read it.
        let inner = retype_into_kernel_object_from(region, moho_abi::object_type::RENDEZVOUS).ok();
        let Some(inner) = inner else {
            give_up(self, Some(region), COULD_NOT_BUILD_THE_CHILD);
            return;
        };
        self.spawn.fill_child(label, inner);
        let started = self.build_shell_child(request, program, words.1, (region, inner, label));
        if !started {
            give_up(self, Some(region), COULD_NOT_BUILD_THE_CHILD);
            return;
        }
        // **The child's result endpoint, to its parent** (milestone 52 (subshells without `fork`)):
        // `WRITE` alone, with `SHELL_CHILD_STARTED` so the parent's wait stays in step and takes
        // and deletes the copy; the child's status reaches the parent from the service at the
        // child's reap, and every job inside the child is held and reports on the child's own exit
        // endpoint, so there is no fault to relay. The parent is parked on that endpoint, having
        // sent the whole request, and the copy is a derivation of ours, gone with the child's
        // region.
        let sent = user_mode_runtime::send_capability(
            request.answer,
            inner,
            moho_abi::rights::WRITE,
            spawn_protocol::SHELL_CHILD_STARTED,
        );
        self.say_lost_send(sent, b"result endpoint");
        // **The child's region, to its parent** (nifeos/nife#4774, ruled 2026-12-12 (UTC)): `WRITE`,
        // the one right `DESTROY` takes, with the child's label in the word, so a `^C` at the
        // parent's prompt can end a child that never ends and then release the label, which this
        // service answers `SHELL_CHILD_FAILED` for at the reap. Sent rather than split from the
        // parent's own budget, because only this service reads the image and knows how large the
        // region is. Our copy goes next, so the capability moves to the party that asked for the
        // child and is not multiplied: a held job's region is the parent's in the same way
        // (milestone 933 (every job is built the way a supervised job is)). A parent whose table
        // is full takes the word without it, and its `^C` cannot end the child.
        let sent = user_mode_runtime::send_capability(
            request.answer,
            region,
            moho_abi::rights::WRITE,
            spawn_protocol::shell_child_region_word(label),
        );
        self.say_lost_send(sent, b"region");
        capability_delete(region);
    }

    /// **The region the isolated child shell `program` is built in**, split from the console's
    /// arena after it is charged to the console's ceiling (fork 2 A of nifeos/nife#4784), or `None`
    /// with the reason said and the route `label` forgotten.
    ///
    /// The plain split is the one [`grant_region`](Service::grant_region) uses on the same arena:
    /// no reaped message frees arena pages.
    fn child_region_from_arena(
        &mut self,
        program: &static_elf::Elf<'_>,
        label: u64,
    ) -> Option<u64> {
        let give_up = |service: &mut Self, why: &[u8]| {
            service.say_refusal(why);
            service.spawn.forget_child(label);
        };
        let pages = shell_child_region_pages(program);
        let committed = user_mode_runtime::memory_region_usage(
            self.c.console_arena,
            moho_abi::usage::COMMITTED,
        );
        if committed < 0 {
            give_up(self, COULD_NOT_BUILD_THE_CHILD);
            return None;
        }
        if self
            .c
            .session_ledger
            .admit(RootSession::Console, committed as u64, pages)
            .is_err()
        {
            give_up(self, AT_THE_CEILING_FOR_A_SHELL);
            return None;
        }
        match memory_region_split(self.c.console_arena, pages) {
            Ok(region) => Some(region),
            Err(()) => {
                give_up(self, NO_ROOM_FOR_A_SHELL);
                None
            }
        }
    }

    /// **Build the isolated child shell in `region` and start it** with its parent's `START` words
    /// `start`: its directory, its arguments page, its badged spawn and status copies and its
    /// supervision, placed slot for slot by [`spawn_protocol::SHELL_CHILD_SLOTS`], with `inner` as
    /// its result endpoint. Every capability that was only the means of building is deleted here,
    /// started or not. Returns whether the child runs; on `false` the directory's window is released
    /// and the caller reclaims `region`.
    fn build_shell_child(
        &mut self,
        request: &Request,
        program: &static_elf::Elf<'_>,
        start: (u64, u64, u64),
        (region, inner, label): (u64, u64, u64),
    ) -> bool {
        let (own_region, terminal_sink, spawning) =
            (self.c.own_ut, self.c.term_sink, self.c.spawn_ep);
        // Its directory, wired exactly as a job's own grant is (`§92 (a caretaker is supervised by
        // the client it serves)`): the caretaker is built in the child's region, so the child's one
        // reap ends both.
        let directory = self.wire_directory(request, None, Some(region), label, (false, None));
        let arguments = request
            .args_seen
            .and_then(|theirs| copy_args(own_region, region, theirs, |_| true));
        let spawn_copy = badged(spawning, spawn_protocol::shell_request_badge(label)).ok();
        let status_copy = badged(spawning, spawn_protocol::shell_status_badge(label)).ok();
        let fault = self.supervision(request, label);
        let budget = request.delegated.budget;
        // **The child's own session ledger page** (nifeos/nife#4824, fork 9a): one frame retyped
        // from the child's own budget, never its parent's. The child holds it at
        // `SHELL_CHILD_SLOTS.ledger`; a child whose budget cannot pay for it holds none, and its
        // jobs then say they hold no page.
        let ledger = budget.and_then(|b| retype_page_frame(b).ok());
        let built = match (
            directory.narrowed,
            arguments,
            spawn_copy,
            status_copy,
            fault,
            (budget, terminal_sink, directory.channel),
        ) {
            (
                Some(directory_endpoint),
                Some(arguments),
                Some(spawn_copy),
                Some(status_copy),
                Some(fault),
                (Some(budget), Some(sink), Some(channel)),
            ) => {
                // **The window the caretaker serves, not the pool it came from**: the child trades
                // bytes with its own directory through the same one-page window its caretaker
                // forwards from, and the pool would hand it every other client's channel.
                let maps = [
                    (
                        spawn_protocol::SHELL_ARGUMENTS_PAGE,
                        arguments,
                        moho_abi::address_space::MAP_READ_ONLY,
                    ),
                    (
                        FS_CLIENT_PAGE_VA,
                        channel.page,
                        moho_abi::address_space::MAP_READ_WRITE,
                    ),
                ];
                // Slot for slot, [`spawn_protocol::SHELL_CHILD_SLOTS`], which the child reads its
                // whole endowment from: a slot left out is a capability it does not hold.
                let capabilities = [
                    (sink, moho_abi::rights::WRITE),
                    (spawn_copy, moho_abi::rights::WRITE),
                    (inner, moho_abi::rights::READ),
                    (budget, moho_abi::rights::ALL),
                    (directory_endpoint, moho_abi::rights::WRITE),
                    (status_copy, moho_abi::rights::WRITE),
                    // Slot 6, `SHELL_CHILD_SLOTS.ledger`, only when there is a page to place.
                    (
                        ledger.unwrap_or(0),
                        moho_abi::rights::READ | moho_abi::rights::GRANT,
                    ),
                ];
                let held = spawn_protocol::SHELL_CHILD_SLOTS.ledger as usize
                    + usize::from(ledger.is_some());
                build_child(
                    own_region,
                    region,
                    program,
                    &ChildEndowment {
                        capabilities: &capabilities[..held],
                        maps: &maps,
                        fault: Some(fault),
                        stack_pages: SHELL_STACK_PAGES,
                        ..ChildEndowment::new(Retention::Nothing)
                    },
                )
                .ok()
            }
            _ => None,
        };
        // Its own `START` words: the role this service built it in, then the rights its directory
        // carries; the third word is the clock slot, which a child holds none of (the pass set the
        // parent sent rode in that word on the wire, and is the route's, never the child's).
        let started = built.is_some_and(|child| start_child(child, start.0, start.1, 0));
        self.keep_child_ledger(request, (label, started), ledger, budget);
        // Every capability that was only the means of building goes now: the child holds its own
        // copies of what it was given.
        for copy in [spawn_copy, status_copy, arguments, fault]
            .into_iter()
            .flatten()
        {
            capability_delete(copy);
        }
        for endpoint in [directory.narrowed, directory.sync_ep]
            .into_iter()
            .flatten()
        {
            capability_delete(endpoint);
        }
        if let Some(channel) = directory.channel {
            capability_delete(channel.page);
            if directory.narrowed != Some(channel.ep) {
                capability_delete(channel.ep);
            }
        }
        if let (false, Some(w)) = (started, directory.window) {
            self.spawn.release(w);
        }
        started
    }

    /// **The child's ledger page is kept only for a child that runs**: the route then owns the
    /// frame and the budget capability, and deletes both at the child's reap.
    fn keep_child_ledger(
        &mut self,
        request: &Request,
        (label, started): (u64, bool),
        ledger: Option<u64>,
        budget: Option<u64>,
    ) {
        if started {
            if let (Some(frame), Some(budget)) = (ledger, budget) {
                if self.spawn.hold_ledger(label, frame, budget) {
                    request.delegated.budget_kept.set(true);
                } else {
                    capability_delete(frame);
                }
            }
        } else if let Some(frame) = ledger {
            capability_delete(frame);
        }
    }

    /// **Say why `req`'s isolated child was not built, and answer its parent**: the reason on the
    /// terminal's sink, then [`spawn_protocol::SHELL_CHILD_FAILED`], which is the word its parent is
    /// parked on (milestone 52). For the refusals that happen before there is a child to answer for.
    fn refuse_shell_child(&self, request: &Request, why: &[u8]) {
        self.say_refusal(why);
        send(request.answer, spawn_protocol::SHELL_CHILD_FAILED, 0, 0);
    }

    /// **Say that a capability for a running child did not reach its parent**: `what` names it and
    /// `sent` is the send's answer, said with the error's number when it is negative. The child
    /// runs either way, but the parent does not learn that it started (the result endpoint) or
    /// cannot end it on `^C` (the region), and nothing else would say so (nifeos/nife#4780).
    ///
    /// Name: provisional, minted 2026-12-12 (UTC) by lane/swish-c-interrupt.
    fn say_lost_send(&self, sent: i64, what: &[u8]) {
        if sent >= 0 {
            return;
        }
        let mut line = [0u8; 128];
        let mut n = 0;
        for part in [
            b"  swish -c: the child shell's ".as_slice(),
            what,
            b" did not reach its parent (error -".as_slice(),
        ] {
            line[n..n + part.len()].copy_from_slice(part);
            n += part.len();
        }
        n += super::children::render_decimal(sent.unsigned_abs(), &mut line[n..]);
        line[n..n + 2].copy_from_slice(b")\n");
        n += 2;
        self.say_refusal(&line[..n]);
    }

    /// **Say why an isolated child was not built**, on the terminal's sink, on the line the parent
    /// started it from (milestone 52). The parent's `swish -c` reports
    /// [`spawn_protocol::SHELL_CHILD_FAILED`] and nothing else: the reason is known here alone, and
    /// a boot with no sink says nothing rather than printing where nothing reads.
    fn say_refusal(&self, why: &[u8]) {
        let Some(sink) = self.c.term_sink else {
            return;
        };
        for words in moho_abi::byte_sink::pack_chunks(why) {
            send(sink, words.word_zero, words.word_one, words.word_two);
        }
    }
}

/// **What the spawn service says when it will not build an isolated child** (milestone 52), on the
/// terminal's sink, ahead of the status its parent waits for. Each names the one thing that went
/// wrong, because the parent's `swish -c` has no other way to know.
const NOT_A_CHILD_REQUEST: &[u8] =
    b"  swish -c: the spawn service refused a request that was not an isolated child's\n";

/// The console's memory has no room for a child's region. See [`NOT_A_CHILD_REQUEST`].
const NO_ROOM_FOR_A_SHELL: &[u8] =
    b"  swish -c: the console's memory has no room for a child shell; nothing was run\n";

/// **Said when the child's process region would pass the console's ceiling** (fork 2 A of
/// nifeos/nife#4784). See [`NOT_A_CHILD_REQUEST`].
const AT_THE_CEILING_FOR_A_SHELL: &[u8] = b"  swish -c: this session is at its memory ceiling, with no room for a child shell; nothing was run\n";

/// The region, the caretaker or the child itself could not be built. See [`NOT_A_CHILD_REQUEST`].
const COULD_NOT_BUILD_THE_CHILD: &[u8] =
    b"  swish -c: the spawn service could not build a child shell\n";

/// **The size of the region in capability `slot`**, in pages, or 0 when the usage answer is
/// negative. The spawn service reads it to check that the child's delegated region is exactly the
/// size its request names.
fn region_size_pages(slot: u64) -> u64 {
    u64::try_from(user_mode_runtime::memory_region_usage(
        slot,
        moho_abi::usage::SIZE_PAGES,
    ))
    .unwrap_or(0)
}

/// **The region an isolated child shell is built in**, in pages (milestone 52):
/// [`program_table::isolated_child_region_pages`] over the child's own image's segments and the
/// taller stack a shell keeps its own endowments on.
fn shell_child_region_pages(program: &static_elf::Elf) -> u64 {
    let image: u64 = program
        .segments()
        .map(|segment| {
            let pages = segment.page_range(process_builder::PAGE_BYTES);
            (pages.end - pages.start) / process_builder::PAGE
        })
        .sum();
    program_table::isolated_child_region_pages(image, SHELL_STACK_PAGES - CHILD_STACK_PAGES)
}
