//! **A spawned job's build and answer**: the interruptible job, the normal job's region, argv,
//! supervision, output and resolver badges, its tidy-up, and the child build itself.
//!
//! A sibling file of [`spawn_loop`](crate::spawn_loop), holding one concern of the spawn service's
//! implementation, not a child module for the reason that module's header gives.
//!
//! Name: provisional, minted 2026-12-17 (UTC) by lane/4973-spawn-loop-decomposition.

use super::*;

impl Service<'_> {
    /// Build and start an interruptible job from the shell's own job untyped, and answer it.
    pub(super) fn spawn_interruptible(
        &self,
        req: &Request,
        elf: Option<&static_elf::Elf>,
        failure: u64,
    ) {
        let own_ut = self.c.own_ut;
        // The requester's endpoint: the boot shell's, or an isolated child's own (milestone 52).
        let result_ep = req.answer;
        // Built from the shell's job untyped with only the job frame mapped: it reports through the
        // frame, and `SPAWN_OK` is the shell's go-ahead to start watching it.
        let built = match (elf, req.delegated.job_ut, req.delegated.job_fr) {
            (Some(e), Some(job), Some(fr)) => build_child(
                own_ut,
                job,
                e,
                &ChildEndowment {
                    maps: &[(
                        CHILD_JOB_PAGE_FRAME_VA,
                        fr,
                        moho_abi::address_space::MAP_READ_WRITE,
                    )],
                    stack_pages: CHILD_STACK_PAGES,
                    ..ChildEndowment::new(Retention::Requester {
                        reason: "the shell suspends its supervised job on ^Z (DECISIONS §309)",
                    })
                },
            )
            .ok(),
            _ => None,
        };
        match built {
            Some(child) => {
                let tcb = child.tcb;
                let ok = start_child(child, 0, req.arg, 0);
                send(
                    result_ep,
                    if ok {
                        spawn_protocol::SPAWN_OK
                    } else {
                        spawn_protocol::SPAWN_FAILED
                    },
                    0,
                    0,
                );
                // The TCB is the one message after `SPAWN_OK` (§309 (a supervised job's
                // `ThreadControlBlock` goes to the shell that asked for it)), which the shell takes
                // first, so this `SEND` cannot strand. A job that did not start owes nothing.
                if ok {
                    hand_to_requester(tcb, result_ep);
                } else {
                    forget_thread_control_block(tcb);
                }
            }
            None if failure == spawn_protocol::SPAWN_NOT_IN_IMAGE => {
                send(result_ep, failure, 0, 0);
            }
            None => {
                send(result_ep, spawn_protocol::SPAWN_FAILED, 0, 0);
            }
        }
    }

    /// Build, start and answer a normal job: its region, its grants, its endowment in the native or
    /// the `std` layout, then the tidy-up and the answer. A grant the job should hold and could not
    /// be given refuses the spawn. See `nifeos/record:notes/system-initializer/the-spawn-service.md`, "A normal job's
    /// region and grants".
    pub(super) fn spawn_job(&mut self, req: &Request, job: &Resolved, program: Option<Buildable>) {
        let own_ut = self.c.own_ut;
        let manifest = job.manifest;
        let wants = Wants::of(manifest);
        // The region comes before any grant: a directory grant's caretaker is built from the same
        // region as the program it serves (§92 (a caretaker is supervised by the client it serves)).
        let std_layout =
            manifest.is_some_and(|m| m.startup == moho_abi::grant::StartupContract::Std);
        let wants_installer = manifest.is_some_and(|m| m.installer);
        let (region, held_misfit) = self.job_region(req, manifest, (std_layout, wants_installer));
        // The index store (milestone 801, ruling I2) takes the `std` layout's one directory slot:
        // only a line that named none, on the owner's console; `answer` refuses a child's first.
        let store = manifest
            .and_then(|m| match m.activation_directory {
                true => Some(ActivationGrant::ReadOnly),
                false => m.index_store.rights().map(ActivationGrant::IndexStore),
            })
            .filter(|_| std_layout && !req.wiring.directory_grant && req.badge == 0);
        // **The job's label, minted before anything is wired**: the caretaker's window and the
        // supervision capability both hang off it, and an isolated child mints its own before it
        // asks for the same wiring (milestone 52).
        let label = self.spawn.label();
        let dir = self.wire_directory(req, manifest, region, label, (wants.sync, store));
        let sources_page = match (dir.index_store, region) {
            (true, Some(r)) => copy_text(own_ut, r, self.c.index_sources),
            _ => None,
        };
        let (installer, catalog_page, installer_failed, catalog_failed) = self.installer_endpoint(
            req,
            job,
            manifest,
            region,
            (std_layout, wants_installer),
            dir.label,
        );
        // Resolver badges only under `job_undertaker`, whose reap forgets the grants; a
        // screen-narrowed job is reaped by the shell (milestone 892's BUGS).
        let eligible = std_layout && wants.network && req.delegated.screen.is_none();
        let (resolvers, resolver_failed) = if eligible {
            self.resolvers_for(req, job, program, dir.label)
        } else {
            (NO_RESOLVERS, false)
        };
        let (stdin, stdin_failed) = self.console_input(req, &wants, std_layout);
        let labeled = self.supervision(req, dir.label);
        let out = self.output(req, labeled);
        let native = self.native_endowment(req, manifest, &wants, &dir, out);
        // The argv copy is carved from the job's region so its reclaim frees the page; a copy that
        // could not be made fails the spawn rather than running without the line's words.
        let (args_page, args_failed) = self.carve_args(job, region, (std_layout, req.args_seen));
        let std_parts = match (std_layout, region) {
            (true, Some(r)) => {
                let parts = (
                    args_page,
                    installer,
                    catalog_page,
                    resolvers,
                    sources_page,
                    stdin,
                    req.delegated.source,
                );
                Some(self.std_layout(r, out, &wants, &dir, parts))
            }
            _ => None,
        };
        let fault = req.delegated.screen.or(labeled);
        let program = program.filter(|_| {
            !dir.dir_failed
                && !dir.sync_failed
                && !args_failed
                && !installer_failed
                && !catalog_failed
                && !resolver_failed
                && !stdin_failed
                && fault.is_some()
                && !held_misfit
        });
        let built = build_job(
            own_ut,
            (program, region),
            (std_layout, std_parts.as_ref()),
            &native,
            (fault, req.wiring.held),
        );
        let tcb = built
            .as_ref()
            .map(|child| child.tcb)
            .filter(|_| req.wiring.held);
        let ok = start_job(built, req, std_layout);
        let leftovers = JobLeftovers {
            tcb,
            dir,
            installer,
            resolvers,
            stdin,
            catalog_page,
            sources_page,
            args_page,
            region,
            labeled,
        };
        self.finish_job(req, ok, job.failure, leftovers);
    }

    /// **A job's region, and whether the request asked for what a held job cannot have.** A held
    /// job is built from the shell's region (milestone 933 (every job is built the way a supervised
    /// job is)), which the progenitor neither carves nor reclaims once the job runs; an image and an
    /// installer holder are held too, the caller paying for both (ruled 2026-12-09 UTC). A quiet
    /// job's output goes to a sink this boot may not have; the honest shell does not ask for one
    /// then, and the build refuses it, with the shell's region given back. So does a held job from
    /// a badge that can hold none ([`SpawnEndpoint::has_held_room`]).
    fn job_region(
        &mut self,
        req: &Request,
        manifest: Option<moho_abi::grant::Manifest>,
        (std_layout, wants_installer): (bool, bool),
    ) -> (Option<u64>, bool) {
        let held_region = req.delegated.held.map(|(region, _)| region);
        let misfit = req.wiring.held
            && (held_region.is_none()
                || (req.wiring.screen && self.c.term_sink.is_none())
                || !self.spawn.has_held_room(req.badge));
        let region = match (held_region, req.wiring.held) {
            (Some(held), _) => Some(held),
            (None, true) => None,
            (None, false) => self.split_job_region(req, manifest, (std_layout, wants_installer)),
        };
        (region, misfit)
    }

    /// **The console input of a `std` job that declares it, and whether it went without.** A
    /// quiet job's keystrokes are its session's, so it gets none. A job an isolated child asked for
    /// is never given it (milestone 52): `answer` refuses that request first, and this fails the
    /// spawn rather than grant the keyboard should a later path reach here.
    fn console_input(&self, req: &Request, wants: &Wants, std_layout: bool) -> (Option<u64>, bool) {
        let quiet = req.delegated.screen.is_some() || (req.wiring.held && req.wiring.screen);
        let wants_stdin = std_layout && wants.console_input && !quiet;
        let owner = spawn_protocol::shell_request_label(req.badge).is_none();
        let badge = u64::from(moho_abi::terminal::Badge::STDIN);
        let stdin = (wants_stdin && owner)
            .then(|| badged(self.c.boot_terminal, badge).ok())
            .flatten();
        (stdin, wants_stdin && stdin.is_none())
    }

    /// **The job's supervision capability: `deaths` badged with its label** (§148 (resolves by
    /// asking the kernel)). No label, no build: a job not recognized at its reap would hold its
    /// window for the rest of the boot. A held job is supervised on the shell's endpoint, with the
    /// same label. `None` for a screen-narrowed job, whose supervisor is the shell's own.
    pub(super) fn supervision(&self, req: &Request, label: u64) -> Option<u64> {
        if req.delegated.screen.is_some() {
            return None;
        }
        let supervisor = req.delegated.held.map_or(self.c.deaths, |(_, exit)| exit);
        badged(supervisor, label).ok()
    }

    /// Split a normal job's region from the job pool, sized by its layout (an installer holder's
    /// with room for the packages it stages, `program_table::named_std_region_pages`). An image
    /// gets none: its region is the shell's, held ([`Service::lay_image`]).
    fn split_job_region(
        &mut self,
        req: &Request,
        manifest: Option<moho_abi::grant::Manifest>,
        (std_layout, _wants_installer): (bool, bool),
    ) -> Option<u64> {
        let jobs_ut = self.c.jobs_ut;
        if req.wiring.image {
            None
        } else if let (true, Some(m)) = (std_layout, manifest) {
            self.spawn
                .split(jobs_ut, program_table::named_std_region_pages(&m))
        } else {
            self.spawn.split(
                jobs_ut,
                if req.wiring.directory_grant {
                    DIR_JOB_REGION_PAGES
                } else {
                    JOB_REGION_PAGES
                },
            )
        }
    }

    /// **The argv copy a `std` job gets**, carved from the job's own region so its reclaim frees
    /// the page, and whether a copy the line asked for could not be made, which fails the spawn
    /// rather than running the job without the line's words.
    fn carve_args(
        &mut self,
        job: &Resolved,
        region: Option<u64>,
        (std_layout, seen): (bool, Option<u64>),
    ) -> (Option<u64>, bool) {
        let own_ut = self.c.own_ut;
        let page = match (std_layout, region, seen) {
            (true, Some(r), Some(theirs)) => copy_args(own_ut, r, theirs, |copy| {
                moho_abi::grant::page_verb(copy, &mut [0u8; moho_abi::grant::MAXIMUM_VERB_BYTES])
                    == job.verb()
            }),
            _ => None,
        };
        (page, std_layout && seen.is_some() && page.is_none())
    }

    /// Choose a normal job's output and its rights: the delegated sink, the terminal's sink for a
    /// screen-narrowed tail (§106 (an unredirected tail stage's output goes to the screen)), or the
    /// shared result endpoint. The child cannot tell which it holds. See
    /// `nifeos/record:notes/system-initializer/the-child-layouts.md`.
    fn output(&self, req: &Request, labeled: Option<u64>) -> (u64, u64) {
        let quiet = req.delegated.screen.is_some() || (req.wiring.held && req.wiring.screen);
        let default_screen = self.c.term_sink.filter(|_| quiet);
        // A held job that is not quiet answers on the shell's own endpoint, through the copy that
        // carries its label, so its output and its death arrive in order on one endpoint
        // (milestone 933).
        let held_output = labeled.filter(|_| req.wiring.held && !quiet);
        (
            req.delegated
                .sink
                .or(default_screen)
                .or(held_output)
                .unwrap_or(req.answer),
            moho_abi::rights::WRITE,
        )
    }

    /// **The resolver badges job `label` is placed**, and whether one it should hold could not be
    /// granted (milestone 892): the table's one zone for a program in it, or an installed image's
    /// zones, each its note asks for, at most one per resolver slot.
    fn resolvers_for(
        &mut self,
        req: &Request,
        job: &Resolved,
        program: Option<Buildable>,
        label: u64,
    ) -> (Resolvers, bool) {
        let mut out = NO_RESOLVERS;
        if let Some(zone) = req.prog.and_then(Program::resolver_zone) {
            let (copy, failed) = self.spawn.resolver_for(label, Some(zone));
            out[0] = copy;
            return (out, failed);
        }
        let (Some(_), Some(program)) = (job.image_digest, program) else {
            return (out, false);
        };
        let Ok(Some(note)) = program.note(
            moho_abi::capability_manifest_note::OWNER,
            moho_abi::capability_manifest_note::MANIFEST,
        ) else {
            return (out, false);
        };
        let Ok(asked) = moho_abi::capability_manifest_note::zones(note) else {
            return (out, false);
        };
        let (mut n, mut failed) = (0, false);
        for zone in asked.iter() {
            if failed || n == out.len() {
                break;
            }
            let Ok(zone) = core::str::from_utf8(zone) else {
                continue;
            };
            let (copy, f) = self.spawn.resolver_for(label, Some(zone));
            out[n] = copy;
            n += 1;
            failed |= f;
        }
        (out, failed)
    }

    /// Tidy up after a normal job and answer it: delete every capability that was only the means
    /// of building, built or not, give back a window or a region nothing came to hold, and send
    /// what the shell is owed. See `nifeos/record:notes/system-initializer/the-spawn-service.md`, "After the build".
    fn finish_job(
        &mut self,
        req: &Request,
        ok: bool,
        failure: (u64, u64, u64),
        left: JobLeftovers,
    ) {
        // The requester's endpoint: the boot shell's, or an isolated child's own (milestone 52).
        let result_ep = req.answer;
        let JobLeftovers {
            tcb,
            dir,
            installer,
            resolvers,
            stdin,
            catalog_page,
            sources_page,
            args_page,
            region,
            labeled,
        } = left;
        let label = dir.label;
        if let Some(l) = labeled {
            capability_delete(l);
        }
        // The reply endpoint is kept until the reap, filed by label, so an answer finds it. There is
        // room to file it: a spawn that found none made no installer and was refused.
        if let Some((inst, reply)) = installer {
            capability_delete(inst);
            let kept = ok
                && req
                    .prog
                    .is_some_and(|p| self.spawn.hold_reply(label, reply, p.name()));
            if !kept {
                capability_delete(reply);
            }
        }
        for page in [catalog_page, sources_page].into_iter().flatten() {
            capability_delete(page);
        }
        // A job that never started is never reaped, so its resolver grant is forgotten now.
        if !ok {
            self.spawn.forget_resolver(label);
        }
        // A window whose job never started is free now. A job answering on `result_ep` under
        // `job_undertaker` may be waited for: the shell reads it out before its next request
        // ([`ReapsDue`]).
        match (ok, dir.window, dir.mounted) {
            (false, Some(w), false) => self.spawn.release(w),
            (false, Some(w), true) => self.spawn.disk_windows.release(w),
            _ => {}
        }
        if ok && labeled.is_some() && req.delegated.sink.is_none() && !req.wiring.held {
            self.spawn.due.expect(label);
        }
        for endpoint in [dir.narrowed, dir.sync_ep, stdin]
            .into_iter()
            .chain(resolvers)
            .flatten()
        {
            capability_delete(endpoint);
        }
        if let Some(ch) = dir.channel {
            capability_delete(ch.page);
            // A bound channel's endpoint is `narrowed`, already deleted above, unless a caretaker
            // serves a set over it, and then `narrowed` is the caretaker's.
            if dir.narrowed != Some(ch.ep) {
                capability_delete(ch.ep);
            }
        }
        if let Some(page) = args_page {
            capability_delete(page);
        }
        // Nothing holds a capability to a live job's memory: since §32 (a supervisor may collect a
        // corpse) the reap is a supervision-endpoint method. A failed job is reclaimed now.
        if let Some(r) = region {
            if !ok {
                reclaim(r);
            }
            // A held region is the shell's, in `Delegated::release`'s list already.
            if !req.wiring.held {
                capability_delete(r);
            }
        }
        // A redirected or screen-narrowed child answers elsewhere, so the shell gets one ack here;
        // an unredirected child's own message is the shell's read, and a failure is the sentinel.
        if req.wiring.held {
            // One answer, the label with it, then the job's `ThreadControlBlock` as the one message
            // after a good one, which the shell takes first (§309), so this `SEND` cannot strand.
            let (w0, w1, w2) = if ok {
                // Only its shell may release it, and only once its region is back (nifeos/nife#4884).
                if let Some(r) = region
                    && self.spawn.hold_label(label, req.badge, r)
                {
                    req.delegated.region_kept.set(true);
                }
                spawn_protocol::held_answer(label)
            } else {
                failure
            };
            send(result_ep, w0, w1, w2);
            match tcb {
                Some(tcb) if ok => hand_to_requester(tcb, result_ep),
                Some(tcb) => forget_thread_control_block(tcb),
                None => {}
            }
        } else if req.wiring.sink || req.wiring.screen {
            let (w0, w1, w2) = if ok {
                (spawn_protocol::SPAWN_OK, 0, 0)
            } else {
                failure
            };
            send(result_ep, w0, w1, w2);
        } else if !ok {
            let (w0, w1, w2) = failure;
            send(result_ep, w0, w1, w2);
        }
        // The shell drains the second stream to `Operation::END_OF_STREAM` before reading anything else, and a
        // child never built cannot end it, so the progenitor does.
        if !ok && let Some(ep) = req.delegated.diagnostics {
            send(ep, moho_abi::byte_sink::end_of_stream(), 0, 0);
        }
    }
}

/// Start a normal job's built child with its argument registers: zero for a `std` program, whose
/// words are on its argument page (§170 (how a foreign program is told what to do)), the grant's
/// own words behind a directory grant (`spawn_protocol::GRANT_WORDS`, forwarded unread), and the line's
/// integer otherwise.
fn start_job(built: Option<supervision_contract::Child>, req: &Request, std_layout: bool) -> bool {
    match built {
        Some(child) => {
            let (a0, a1, a2) = match req.grant {
                _ if std_layout => (0, 0, 0),
                Some((_, child)) => child,
                None => (0, req.arg, 0),
            };
            start_child(child, a0, a1, a2)
        }
        None => false,
    }
}

/// Build a normal job's child in its region, in the `std` layout when it has one and the native
/// layout otherwise, born supervised on `fault`. `None` when there is no program or region, or the
/// build failed. A screen-narrowed child's `fault` is the shell's own endpoint (§106), which keeps
/// it out of `deaths`'s domain; see `nifeos/record:notes/system-initializer.md`'s BUGS.
fn build_job(
    own_ut: u64,
    (program, region): (Option<Buildable>, Option<u64>),
    (std_layout, std_parts): (bool, Option<&StdLayout>),
    native: &NativeEndowment,
    (fault, held): (Option<u64>, bool),
) -> Option<supervision_contract::Child> {
    // A held job's `ThreadControlBlock` goes to the shell that asked for it (§309), as a supervised
    // job's does (milestone 933).
    let retention = || {
        if held {
            Retention::Requester {
                reason: "the shell suspends a job it holds on ^Z (milestone 933)",
            }
        } else {
            Retention::Nothing
        }
    };
    let placed: &[(u64, u64, u64)] = &native.placed_buf[..native.placed_n];
    let maps: &[(u64, u64, u64)] = &native.map_buf[..native.map_n];
    match (program, region) {
        (Some(p), Some(r)) if std_layout => std_parts.and_then(|l| {
            p.build(
                own_ut,
                r,
                &ChildEndowment {
                    capabilities: &l.capabilities,
                    placed: l.placed(),
                    maps: l.maps(),
                    fault,
                    stack_pages: std_runtime_contract::STACK_PAGES,
                    ..ChildEndowment::new(retention())
                },
            )
        }),
        (Some(p), Some(r)) => {
            // The fault slot is last, so a named slot the manifest picked cannot collide with it.
            p.build(
                own_ut,
                r,
                &ChildEndowment {
                    capabilities: &native.in_order[..native.n],
                    placed,
                    maps,
                    fault,
                    stack_pages: CHILD_STACK_PAGES,
                    ..ChildEndowment::new(retention())
                },
            )
        }
        _ => None,
    }
}
