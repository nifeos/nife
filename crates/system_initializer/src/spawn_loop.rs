//! The spawn service: `spawn_service`, the loop `boot` ends in, which serves the shell's `run`
//! requests forever, with the caretaker, channel and file-service shapes it carries. Its design is
//! `nifeos/record:notes/system-initializer.md`, "The spawn service".
//!
//! **Each session's ledger page** (nifeos/nife#4824, fork 9a, ruled D on 2026-12-13 (UTC)): a
//! session here is the boot shell, whose budget is the console arena, or an isolated child shell,
//! whose arena is its slice. Each has one frame, retyped from that session's arena when the session
//! is built, and this service rewrites it from the arena's `MemoryRegion::USAGE` records before
//! each job whose request carries it ([`Service::write_ledger`]). The shell passes its page by its
//! pass list; this service places only what the shell passed, at
//! `spawn_protocol::ledger_page::SLOT` with `READ` alone. The service keeps each session's arena
//! capability whole, since nothing narrows a capability within its own table, and uses it only to
//! ask `USAGE`.
//!
//! **This file is the service's vocabulary and request loop**, with the method groups of
//! [`Service`] in sibling files at the crate root: [`job_spawn`](crate::job_spawn) builds and
//! answers a job, [`job_grants`](crate::job_grants) wires its directory and installer grants, and
//! [`child_endowment`](crate::child_endowment) lays out its endowment. They are siblings rather
//! than child modules because §282 (when a file is split, the parent becomes an index) makes any
//! file with children an index, and this file holds the vocabulary; the spawn service's other
//! seam files ([`activation`](crate::activation), [`shell_child`](crate::shell_child),
//! [`region_grant`](crate::region_grant)) sit the same way.
//!
//! Name: provisional (milestone 843's lane, 2026-10-11 UTC).

use super::*;

/// **The two caretakers a directory grant is built from**: `fs_subtree_caretaker` for a directory
/// and everything under it, `fs_nameset_caretaker` for named entries of one directory (milestone
/// 205). `None` when the archive did not carry it, or it did not measure. Name: provisional.
pub(super) struct Caretakers {
    pub(super) subtree: Option<static_elf::Elf<'static>>,
    pub(super) nameset: Option<static_elf::Elf<'static>>,
}

/// The archive entry a spawnable program is loaded from: its own name, for every program.
pub(super) fn archive_name(p: Program) -> Option<&'static str> {
    Some(p.name())
}

/// **Place `capability`, narrowed to `rights`, at `slot` of an idle child's table** (`CAPABILITY_INSERT` with
/// an explicit target, which the ABI numbers from one). `false` if the slot was taken or the right
/// could not be granted.
pub(super) fn place_at(tcb: u64, capability: u64, rights: u64, slot: u64) -> bool {
    user_mode_runtime::thread_control_block_capability_insert(tcb, capability, rights, slot + 1)
        >= 0
}

// The slot the run-unvouched capability is placed in sits just under the kernel's reserved fault
// slot; `grant_plan` states the number without depending on `moho_abi`, so the relation is held here.
const _: () =
    assert!(spawn_protocol::RUN_UNVOUCHED_SLOT == moho_abi::fault::FAULT_RENDEZVOUS_SLOT - 1);

/// Turn a `receive_capability` slot into `Some(slot)`, or `None` if the message carried no capability.
pub(super) fn opt_capability(slot: u64) -> Option<u64> {
    if slot == moho_abi::rendezvous::NO_CAPABILITY {
        None
    } else {
        Some(slot)
    }
}

/// Everything the spawn service holds for its whole life, so the loop's signature says what the progenitor's
/// remaining authority *is*: two channels, one supervision endpoint it only ever delegates from,
/// its bounded budgets and the remainder pool. The root construction budget is deliberately not in
/// here; it is gone.
pub(super) struct Channels {
    /// READ: the shell's `run` requests arrive here.
    pub(super) spawn_ep: u64,
    /// WRITE: a child's answer channel, and our own spawn-failed sentinel.
    pub(super) result_ep: u64,
    /// GRANT: placed `READ` in every job's reserved fault slot, so `job_undertaker` collects it.
    pub(super) deaths: u64,
    /// Our own scratch budget: page tables for the loader's scratch window, and nothing else.
    pub(super) own_ut: u64,
    /// The job pool. One region per job, split off here and returned here when the job is reaped.
    pub(super) jobs_ut: u64,
    /// The installed-programs table's two generations, [`TABLE_GENERATIONS_PAGES`].
    pub(super) table_generations: u64,
    /// **The remainder pool**: every page of the boot's root region that the shell's share and the
    /// budgets above did not take, held here so that none of the machine's memory is lost to user
    /// space (ruled 2026-12-12 UTC). A graphical terminal session's region is split from it and
    /// admitted against its [`RootSession::GraphicalTerminal`] ceiling. `None` when the root had
    /// nothing left.
    pub(super) remainder_pool: Option<u64>,
    /// **The boot shell's session ledger page** (nifeos/nife#4824, fork 9a): the frame the service
    /// writes and the console arena it reads the figures from, or `None` when the shell's budget
    /// could not pay for the frame. See [`LedgerSource`].
    pub(super) shell_ledger: Option<LedgerSource>,
    /// **The console session's arena** (fork 3 A of nifeos/nife#4824): the progenitor's copy of the
    /// shell's budget. What the console has charged is this region's `COMMITTED` watermark, and
    /// [`grant_region`](Service::grant_region) splits each job's region from it. The shell asks for
    /// every job's region and splits none itself; slot 3 is its own region, for what it retypes.
    /// The same capability as `shell_ledger`'s budget: the console's ledger page is read from it.
    pub(super) console_arena: u64,
    /// **The session ledger**: each root session's ceiling, resolved at boot from
    /// [`ROOT_CEILINGS`] and checked against the pool. The console's region requests, a graphical
    /// terminal session's region and a child's process region are admitted against it
    /// ([`SessionLedger::admit`]); an isolated child's slice is charged to the console's ceiling
    /// when the console asks for it.
    pub(super) session_ledger: SessionLedger,
    /// READ on the wall clock, endowed to a child whose manifest declares one (DECISIONS §43).
    pub(super) clock_page: u64,
    /// READ on the inert-configuration page, endowed to a child whose manifest declares
    /// [`moho_abi::grant::Manifest::configuration`] (DECISIONS §111 (inert configuration is a read-only page)). [`clock_page`](Channels::clock_page)'s
    /// twin in every respect: unconditional, read-only, and handed on only where the manifest asks.
    pub(super) config_page: u64,
    /// WRITE-delegable: the endpoint the terminal's sink adapter serves, which is where a declared
    /// second stream goes when the command line named no file for it (DECISIONS §67). `None` when
    /// this initial ramdisk carried no adapter, and then a declaring child simply gets no second
    /// stream. This is authority to *print*, and nothing else: the adapter holds the terminal, we
    /// do not.
    pub(super) term_sink: Option<u64>,
    /// **The file service and the page its clients share with it** (milestone 31 phase 3), or `None`
    /// on a boot with no disk. `WRITE | GRANT` on the endpoint: this is the directory capability a
    /// `fs_subtree_caretaker` attenuates, and the only reason the progenitor keeps it past the boot.
    /// The shell's copy carries no `GRANT`, so the progenitor is the only process here that can
    /// build a caretaker.
    pub(super) fs: Option<Fs>,
    /// **The second mounted tree's service and its client-window pool** (milestone 834 (ioping on nife and Linux)), or `None`
    /// on a boot without one. [`fs`](Channels::fs)'s shape and reason: a directory grant the shell
    /// names through `/disk` is built from this, badged per job
    /// (`program_table::spawn_protocol::in_mounted_tree`).
    pub(super) disk: Option<Fs>,
    /// **A client view of the entropy service** (milestone 111 (endow a child with entropy)),
    /// endowed `WRITE`, the right to `CALL`, to a child whose manifest declares
    /// [`moho_abi::grant::Manifest::entropy`]; the progenitor keeps the full-rights capability it
    /// retyped and never receives on it. `None` on a boot that built no entropy service (no
    /// virtio-rng device, no `entropy` program in the initial ramdisk, or a service that did not
    /// answer `READY`), and then a declaring child gets an empty [`moho_abi::grant::ENTROPY_SLOT`] and
    /// says so rather than drawing predictable bytes. The shell holds none, since nothing it does
    /// as a builtin is unpredictable.
    pub(super) entropy: Option<u64>,
    /// **The network stack's client endpoint** (milestone 590 (provisional)), endowed to a child
    /// whose manifest declares [`moho_abi::grant::Manifest::network`]. [`entropy`](Channels::entropy)'s
    /// shape exactly: the progenitor keeps the full-rights capability it retyped and never receives
    /// on it, and places `WRITE` for a declaring child. `None` on a boot with no NIC or no
    /// `net_stack`, and then a declaring child holds an empty [`moho_abi::grant::NETWORK_SLOT`] and says
    /// so. The shell holds none, for `entropy`'s reason: nothing it does as a builtin reaches the
    /// network.
    pub(super) network: Option<u64>,
    /// **The name resolver** (milestone 892 (a std program at the prompt holds the network and a
    /// resolver)), built and not yet started, or `None` on a boot that built none. The lease
    /// starts it ([`SpawnEndpoint`]), and from then the spawn service mints each resolving job a
    /// badged copy of its endpoint and sends the grant and, at the job's reap, the forget through
    /// it ([`SpawnEndpoint::resolver_for`]).
    pub(super) resolver: Option<IdleResolver>,
    /// **The reboot object** (milestone 805, DECISIONS §251), endowed `WRITE` to a child whose
    /// manifest declares [`moho_abi::grant::Manifest::reboot`], and to nothing else. `None` only on a
    /// kernel that did not grant it, and then a declaring child holds an empty
    /// [`moho_abi::grant::REBOOT_SLOT`] and says so. The shell holds none: restarting the machine is not
    /// something a builtin does.
    pub(super) reboot: Option<u64>,
    /// **The board's PMIC route** (milestone 1062 (the device control planes leave the kernel), step 5), endowed `WRITE` at
    /// [`moho_abi::grant::POWER_MANAGEMENT_CHIP_ROUTE_SLOT`] beside the reboot object, and to nothing
    /// else. `None` on every machine whose kernel spawned no route, and then the declaring child
    /// holds an empty slot and asks the reboot object alone.
    pub(super) power_management_chip_route: Option<u64>,
    /// **The image's package catalog**, measured (milestone 198 rung 3a's installer): one
    /// `<stem> <digest>` line per package the image vouches for (`package_archive::CATALOG`).
    /// Empty when the archive carried none or the table refused it, and then every
    /// `package install` is refused as not cataloged.
    pub(super) catalog: &'static str,
    /// **The image's index sources**, measured (milestone 801 (packages over the internet)):
    /// `package_index::SOURCES_ENTRY`, copied to a package manager holding the index store. Empty
    /// when the archive carried none or the table refused it.
    pub(super) index_sources: &'static str,
    /// **READ on the run-unvouched endpoint** (DECISIONS §219 gate D2): the only receive right on
    /// it. The boot shell and `login` hold `WRITE` at `spawn_protocol::RUN_UNVOUCHED_SLOT`, and `login`
    /// passes `WRITE` to each session it builds. A request that sets `spawn_protocol::Wiring::
    /// run_unvouched` is followed by one `SEND` on it, which this process takes with a `RECEIVE`;
    /// arriving is the proof, because nothing but a holder can send here.
    ///
    /// One slot for the life of the boot, retyped after `login`'s build, the boot's capability peak,
    /// so it is not held across it; `script/swish-check`'s `capability slots:` line says whether
    /// that held.
    pub(super) run_unvouched: u64,
    /// **The boot line discipline's endpoint, `WRITE | GRANT`** (milestone 632 (provisional)):
    /// held for one delivery, a `graphical_terminal` session launched with no virtio keyboard, whose program
    /// reads the boot discipline raw over the UART and echoes to its own screen. Never received
    /// on; the file service pair's shape, and the comment at `term_out`'s delete records why the
    /// shell could not hold this instead. Unused on every boot that launches no such session.
    pub(super) boot_terminal: u64,
    /// **The console's request endpoint** (milestone 1180 (the boot takes its DHCP lease when it
    /// comes)): the lease's lines and the supervision tree's reports are sent on it as kernel lines
    /// are. Never received on.
    pub(super) console: u64,
    /// **The display devices' verdict and the session's measured images** (milestone 632
    /// (provisional)): `held` is false on every boot whose shell got no gpu grants, and then a
    /// `graphical_terminal` request is refused below. The shell, not this process, holds the caps between
    /// boot and launch.
    pub(super) screen: GraphicalTerminalCapabilities,
    /// **Messages the spawn endpoint carried before this loop ran** (milestone 811 (the boot
    /// services leave the kernel)), `(badge, w0, w1, w2)`: whatever came while the progenitor waited
    /// for the file service to be ready, taken first, as if it had come now.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
    pub(super) early: [Option<(u64, u64, u64, u64)>; EARLY_MAXIMUM],
    /// **The kernel's version pair** (decision 1128 step 9), as the kernel handed it to the
    /// progenitor in start word 3. An image whose `INTERFACES` note declares a system call
    /// interface this pair does not serve is refused (`endowed_image`).
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane 1128-step-9-version-pair.
    pub(super) kernel_version: u32,
}

/// The file service, as the progenitor holds it for the life of the boot.
///
/// A struct rather than two `Option<u64>` fields because the two are one fact: a boot either has a
/// filesystem or it does not, and `Some(ep)` with `None` page is not a state that can exist.
#[derive(Clone, Copy)]
pub(super) struct Fs {
    /// The service endpoint, `WRITE | GRANT`. The directory capability, rooted at the image root.
    pub(super) ep: u64,
    /// The frame every client of that service maps to trade bytes with it.
    pub(super) page: u64,
}

/// The spawn service loop: serve the shell's `run` requests forever, as the ELF loader the shell
/// directs. A spawned program holds only what the shell endowed, so it reaches nothing its command
/// line did not name. A normal job is built in a region of the job pool and supervised on `deaths`;
/// an interruptible one is built from the shell's own job untyped and is not supervised here
/// (§24 (interrupting the foreground process)). See `nifeos/record:notes/system-initializer.md`, "The spawn
/// service".
///
/// `spawnable.progs` is indexed by [`Program::id`], so it is [`program_table::PROGRAM_COUNT`] long: a
/// variant added to `grant_plan` without a slot here would be an out-of-bounds read.
pub(super) fn spawn_service(
    mut c: Channels,
    spawnable: &crate::boot_steps::Spawnable,
    care: Caretakers,
    discipline: SessionDiscipline,
    fs_scoped: bool,
) -> ! {
    let spawn_ep = c.spawn_ep;
    let resolver = c.resolver.take();
    let lease = Lease {
        console: c.console,
        resolver,
    };
    let files = c.fs.map(|f| f.ep);
    let mut service = Service {
        c,
        progs: &spawnable.progs,
        absent: &spawnable.absent,
        care,
        discipline,
        fs_scoped,
        fs_mapped: false,
        disk_mapped: false,
        spawn: SpawnEndpoint::new(spawn_ep, files, lease),
    };
    for (badge, w0, w1, w2) in service.c.early.into_iter().flatten() {
        service.spawn.take_early(badge, w0, w1, w2);
    }
    loop {
        service.serve();
        service.spawn.sweep();
    }
}

/// What the spawn service loop carries from one request to the next: the progenitor's remaining
/// authority, the boot's measured images, and the two pieces of state a request can change.
///
/// Its fields are `pub(super)` because the isolated child's build
/// ([`shell_child`](crate::shell_child)), which reads most of them, is in a child file of this
/// module: the one request this service answers from no manifest.
pub(super) struct Service<'a> {
    pub(super) c: Channels,
    pub(super) progs: &'a [Option<static_elf::Elf<'a>>; program_table::PROGRAM_COUNT],
    pub(super) absent: &'a [bool; program_table::PROGRAM_COUNT],
    pub(super) care: Caretakers,
    pub(super) discipline: SessionDiscipline,
    pub(super) fs_scoped: bool,
    /// Whether the file page is mapped here yet, for the installed-programs table (first image
    /// request).
    pub(super) fs_mapped: bool,
    /// Whether the second mounted tree's pool is mapped here yet, for zeroing a window between jobs.
    pub(super) disk_mapped: bool,
    /// The spawn endpoint, its reaped messages, and the windows they free (milestone 685 (a job is
    /// finished when its memory is back)).
    pub(super) spawn: SpawnEndpoint,
}

/// A directory grant's two data messages: the caretaker's words, then the child's.
pub(super) type GrantWords = ((u64, u64, u64), (u64, u64, u64));

/// One spawn request as read off the endpoint, in protocol order: its words, its data messages,
/// its frames, and every capability the shell delegated with it. `pub(super)` for
/// [`shell_child`](crate::shell_child)'s sake, which reads the same request.
pub(super) struct Request {
    pub(super) w0: u64,
    pub(super) badge: u64,
    pub(super) arg: u64,
    pub(super) mem_pages: u64,
    pub(super) wiring: spawn_protocol::Wiring,
    pub(super) interruptible: bool,
    pub(super) prog: Option<Program>,
    pub(super) grant: Option<GrantWords>,
    pub(super) frames: Option<Frames>,
    pub(super) args_seen: Option<u64>,
    /// A directory grant's page as the shell sent it, mapped read-only (`spawn_protocol::DIRECTORY_GRANT_BIT`).
    pub(super) grant_seen: Option<u64>,
    pub(super) delegated: Delegated,
    pub(super) presented: bool,
    /// **Where this request is answered** (milestone 52 (subshells without `fork`)): the boot shell's
    /// result endpoint for the unbadged shell, and an isolated child's own for the programs it runs.
    /// Every answer a job's output, a spawn's failure and a death reach goes here, so a child's jobs
    /// never write on the endpoint its parent is waiting on.
    pub(super) answer: u64,
}

impl Request {
    /// Whether this request routes to [`Service::launch_graphical_terminal`]: either half alone
    /// routes there as well, to be refused rather than half-endowed.
    fn graphical(&self) -> bool {
        self.wiring.graphics || self.prog == Some(Program::GraphicalTerminal)
    }
}

/// What a request resolved to before anything is built: the one manifest, the word a refusal
/// answers with, whether an image was endowed, and the verb read from its argv.
pub(super) struct Resolved {
    pub(super) manifest: Option<moho_abi::grant::Manifest>,
    /// The reply a job that is not built answers with: a sentinel and the two words it carries.
    pub(super) failure: (u64, u64, u64),
    /// **The image was laid and endowed**, so the job is built from it.
    pub(super) image_endowed: bool,
    /// The digest of an image the live generation vouched for, which its zone grants are keyed on
    /// (milestone 892).
    pub(super) image_digest: Option<measured_boot::Digest>,
    pub(super) verb: [u8; moho_abi::grant::MAXIMUM_VERB_BYTES],
    pub(super) verb_len: Option<usize>,
    /// **The approval a delegated line asked to act within** (milestone 911 (scripted installs
    /// grant only what the owner's approval file allows)), as the line's `--within <name>` said.
    pub(super) within: [u8; 32],
    pub(super) within_len: Option<usize>,
}

impl Resolved {
    /// The verb the line's argv carried, if it carried one.
    pub(super) fn verb(&self) -> Option<&[u8]> {
        self.verb_len.map(|n| &self.verb[..n])
    }
}

/// A package manager's installer and reply endpoints, its catalog page, and whether each of the
/// two that its manifest declared failed.
pub(super) type PackageParts = (Option<(u64, u64)>, Option<u64>, bool, bool);

/// What a `std` child is placed beyond [`Wants`]: its argv page, installer endpoints, catalog page,
/// resolver badges, index sources page, standard input and the line's input stream.
pub(super) type StdParts = (
    Option<u64>,
    Option<(u64, u64)>,
    Option<u64>,
    Resolvers,
    Option<u64>,
    Option<u64>,
    Option<u64>,
);

/// The capabilities a normal job's directory grant and sync-only grant were wired from: its label,
/// its window, the bound or caretaker channel, and what the child is handed in slot 0 and slot 8.
pub(super) struct DirWiring {
    pub(super) label: u64,
    pub(super) window: Option<u64>,
    pub(super) channel: Option<Fs>,
    pub(super) narrowed: Option<u64>,
    pub(super) dir_failed: bool,
    pub(super) sync_ep: Option<u64>,
    pub(super) sync_failed: bool,
    /// Whether `narrowed` is the machine's index store rather than a directory the line named
    /// (milestone 801 (packages over the internet)).
    pub(super) index_store: bool,
    /// Whether `window` is the second mounted tree's (milestone 834) rather than the file
    /// service's, which is the pool it goes back to.
    pub(super) mounted: bool,
}

/// A native child's endowment: its in-order capabilities, its named slots, and its mappings.
pub(super) struct NativeEndowment {
    pub(super) in_order: [(u64, u64); 6],
    pub(super) n: usize,
    pub(super) placed_buf: [(u64, u64, u64); 10],
    pub(super) placed_n: usize,
    pub(super) map_buf: [(u64, u64, u64); 5],
    pub(super) map_n: usize,
}

/// What a normal job holds that the progenitor must give back or delete once it has started (or
/// failed to): everything [`Service::finish_job`] tidies.
pub(super) struct JobLeftovers {
    /// A held job's `ThreadControlBlock`, kept by [`Retention::Requester`] to hand to the shell
    /// after a good answer, or to delete after a bad one (milestone 933).
    pub(super) tcb: Option<u64>,
    pub(super) dir: DirWiring,
    pub(super) installer: Option<(u64, u64)>,
    /// The badged copies of the resolver's endpoint the child was placed, one per zone (milestone
    /// 892).
    pub(super) resolvers: Resolvers,
    /// The badged copy of the terminal endpoint the child was placed as its stdin (milestone 892).
    pub(super) stdin: Option<u64>,
    pub(super) catalog_page: Option<u64>,
    /// The child's copy of the image's index sources (milestone 801).
    pub(super) sources_page: Option<u64>,
    pub(super) args_page: Option<u64>,
    pub(super) region: Option<u64>,
    pub(super) labeled: Option<u64>,
}

impl Service<'_> {
    /// Serve one request on the spawn endpoint, whatever its shape, to its answer.
    ///
    /// # BUGS
    ///
    /// - No test sends a malformed request: only the boot shell holds this endpoint unbadged, and
    ///   it sends none. Badged copies are answered before `read_request`.
    fn serve(&mut self) {
        let Channels {
            result_ep,
            own_ut,
            table_generations,
            fs,
            ..
        } = self.c;
        let (w0, w1, w2, badge) = self.spawn.request();
        // Whatever the request, an ended `graphical_terminal` session's region goes back first, so
        // its pages are back in the remainder pool before anything is split from it. Its answer is
        // read again by a launch, which a session still held refuses.
        self.c.screen.retire_ended_session();
        // **An isolated child's last word** (milestone 52): its status, which is its parent's
        // answer once the child is reaped (nifeos/nife#4785). Asked first, because it is a whole
        // request in one message: the child sends it and exits, and nothing else it sends wears
        // this badge.
        if let Some(label) = spawn_protocol::shell_status_label(badge) {
            self.spawn.child_status(label, w0);
            return;
        }
        // An installer endpoint's request (§270 (a package manager holds an installer endpoint, not
        // the spawn endpoint)): nothing past this first message is read, and the answer goes to the
        // holder's own reply endpoint, because the shell is reading `result_ep` meanwhile.
        if let Some(label) = spawn_protocol::installer_label(badge) {
            serve_installer(
                label,
                spawn_protocol::installer_approval(badge),
                (w0, w1, w2),
                &mut self.spawn,
                (own_ut, table_generations, fs, self.c.catalog),
                &mut self.fs_mapped,
            );
            return;
        }
        // The shell says a job it held is gone (milestone 933): its window, resolver grants and
        // installer reply are free from now on, if the sender holds the label (nifeos/nife#4883).
        // Nothing is answered either way, and nothing else is read.
        if let Some(label) = spawn_protocol::released_label(w0, w2) {
            self.spawn.release_from(badge, label);
            return;
        }
        // A shell asks for a job's region (nifeos/nife#4784, J5): a whole request in its first
        // message, answered from the console's arena.
        if let Some(pages) = spawn_protocol::region_request_pages(w0, w2) {
            self.grant_region(badge, pages);
            return;
        }
        // An edit to the installed-programs table, not a spawn: asked first, because under this bit
        // no other bit of word 2 means anything.
        if let Some(verb) = spawn_protocol::activation(w1, w2) {
            // **Only the owner's console edits the table here** (DECISIONS §221 (the boot prompt is
            // the owner's console)): the boot shell is the one unbadged holder of this endpoint. An
            // isolated child holds a badged copy (milestone 52), and its vouch, install, removal,
            // rollback or approval is read to its end and answered `NotServedHere`, as the
            // installer endpoint answers a verb it does not serve, with nothing written.
            if badge != 0 {
                drain(&mut self.spawn, Some(verb), w0);
                let (r0, r1, r2) = spawn_protocol::activation_reply(
                    spawn_protocol::ActivationStatus::NotServedHere,
                    0,
                    0,
                );
                // Where that child reads, not the endpoint its parent waits on (milestone 52), and
                // asked once the request is drained: a parent's release meanwhile leaves no route.
                send(self.spawn.answer_to(badge, result_ep), r0, r1, r2);
                return;
            }
            let answer = activate(
                verb,
                w0,
                &mut self.spawn,
                &Activating {
                    own_ut,
                    table_generations,
                    fs,
                    catalog: self.c.catalog,
                    manager: installed_programs::OWNER,
                    allowed: None,
                },
                &mut self.fs_mapped,
                // The spawn endpoint's activation verbs are the owner's vouch and install;
                // the store's records are read on the installer endpoint's requests, where
                // the check is.
                None,
            );
            // Only a vouch arrives here, and a vouch's answer names no member and no holder.
            let (r0, r1, r2) = spawn_protocol::activation_reply(answer.status, answer.live, 0);
            send(result_ep, r0, r1, r2);
            return;
        }
        let req = self.read_request((w0, w1, w2), badge);
        // Every request read to its end is answered by `answer`, whichever way it returns, and only
        // then are the delegated copies released, so no early return in it can keep one.
        self.answer(&req);
        req.delegated.release();
    }

    /// Answer a spawn request read to its end: a `graphical_terminal` launch, an interruptible
    /// job or a normal one. The delegated capabilities are [`serve`](Service::serve)'s to release
    /// afterwards, so a path here may return at any point.
    fn answer(&mut self, req: &Request) {
        // **The isolated child** (milestone 52 (subshells without `fork`), DECISIONS §160 (what a
        // subshell copies)): its own builder, because it is
        // endowed from this service's holdings rather than from a manifest.
        if req.wiring.shell_child {
            self.spawn_shell_child(req);
            return;
        }
        // **A directory grant from a child that stands below the tree root** (milestone 52): every
        // caretaker is built by descending from that root, so the grant would name things in the
        // root's tree rather than the child's. Refused before anything is built, and the child's
        // shell prints it as a refusal of the line.
        if req.wiring.directory_grant
            && self.spawn.child_of(req.badge).is_some_and(|r| r.below_root)
        {
            send(req.answer, spawn_protocol::SPAWN_CHILD_BELOW_ROOT, 0, 0);
            return;
        }
        // **What only the owner's console is given** (DECISIONS §221 (the boot prompt is the
        // owner's console), milestone 52): a graphical session, refused a child before anything is
        // built. A program's own parts are refused below, once its verb narrowed the manifest.
        if let Some(word) = spawn_protocol::owners_console_refusal(req.badge, req.graphical(), None)
        {
            send(req.answer, word, 0, 0);
            return;
        }
        let loaded = self.lay_image(req);

        if req.graphical() {
            self.launch_graphical_terminal(req);
            return;
        }

        let job = self.resolve(req, loaded.as_ref());
        let progs = self.progs;
        let program = if req.wiring.image {
            match &loaded {
                Some(Ok(Loaded {
                    laid: Ok(image), ..
                })) if job.image_endowed => Some(Buildable::Laid(image)),
                _ => None,
            }
        } else {
            req.prog
                .and_then(|p| progs[p.id() as usize].as_ref())
                .map(Buildable::Parsed)
        };

        // **And a program whose manifest, narrowed by the line's verb, declares a part only the
        // owner's console holds** (DECISIONS §221, step 3 fork A of nifeos/nife#4829): console
        // input, the installer, the catalog, the index store and the activation directory all
        // reach the console's own holdings. The first it declares is named with its own word. The
        // manifest is the one the grant reads ([`Service::console_input`]), so a verb that drops a
        // part is not refused for it (nifeos/nife#4773). Nothing is built.
        if let Some(word) =
            spawn_protocol::owners_console_refusal(req.badge, false, job.manifest.as_ref())
        {
            send(req.answer, word, 0, 0);
            return;
        }
        // **Every request is held to what its sender holds** (decision 339: a spawner cannot give
        // what it lacks): the owner's console holds every bit, a child the pass set of its route
        // (`swish -c --pass`, nifeos/nife#4771), and any other badge nothing. A declared authority
        // outside that ceiling is refused, naming the first, before anything is built; one inside
        // it is granted by the manifest as for any job.
        let ceiling = spawn_protocol::pass_ceiling(
            req.badge,
            self.spawn.child_of(req.badge).map(|r| r.passed),
        );
        if let Some(word) = Wants::of(job.manifest).not_passed(ceiling) {
            send(req.answer, word, 0, 0);
            return;
        }
        // **The session's figures, as of now** (fork 9a): written before the job is built, so the
        // page a job maps already holds what its session had spent when it was asked for.
        if req.wiring.ledger {
            self.write_ledger(req.badge);
        }
        if req.interruptible {
            // An image is never interruptible, so only the sentinel word can be due here.
            let elf = match program {
                Some(Buildable::Parsed(elf)) => Some(elf),
                _ => None,
            };
            self.spawn_interruptible(req, elf, job.failure.0);
        } else {
            self.spawn_job(req, &job, program);
        }
    }

    /// Read the rest of a spawn request off the endpoint, in the order the shell sent it: the
    /// directory grant's words, the image's frames, the argv and name set, then every capability.
    fn read_request(&mut self, (w0, w1, w2): (u64, u64, u64), badge: u64) -> Request {
        let Channels {
            own_ut,
            run_unvouched,
            ..
        } = self.c;
        let spawn = &mut self.spawn;
        let arg = spawn_protocol::program_argument(w1);
        let mem_pages = spawn_protocol::memory_grant_pages(w2);
        let wiring = spawn_protocol::wiring(w2);
        let interruptible = wiring.interruptible;
        // **Under `IMAGE_BIT` word 0 is a length, not a program** (DECISIONS §219 option D), so no
        // row of `progs` is consulted: the program is whatever the bytes are.
        let prog = if wiring.image {
            None
        } else {
            Program::from_id(spawn_protocol::program_id(w0))
        };

        // The directory grant's two data messages come before any capability, and are drained here
        // because the shell has already sent them: left behind, the next command would read them.
        let grant = wiring
            .directory_grant
            .then(|| (spawn.receive(), spawn.receive()));

        // The image's frames, after the data and before every other capability (option D of §219
        // (how the shell names an installed program to the spawner)): mapped now, copied only once
        // the request is read to its end, since a carve may wait for a reap ([`take_frames`]).
        // Any shape but a plain line is drained and refused.
        let frames = wiring
            .image
            .then(|| take_frames(spawn, spawn_protocol::image_len(w0), own_ut));

        // The argv's frame, then a directory grant's page (milestone 205 (how a foreign program is
        // told what to do), milestone 1122 (every name travels on a page)): taken whenever
        // announced, whatever the program, so both sides stay in lockstep.
        let args_seen = if wiring.program_arguments {
            receive_args(spawn, own_ut)
        } else {
            None
        };
        let grant_seen = if wiring.directory_grant {
            receive_args(spawn, own_ut)
        } else {
            None
        };

        let delegated = receive_delegated(spawn, wiring, mem_pages);
        // The run-unvouched proof (§219 gate D2) is the last message of any request that claimed it,
        // taken whether or not this one needs it so the caller's `SEND` never waits.
        let presented = wiring.run_unvouched && {
            receive(run_unvouched);
            true
        };
        // Asked after every receive: a child's request its parent released meanwhile has no
        // route, and is answered nowhere rather than on the parent's endpoint.
        let answer = spawn.answer_to(badge, self.c.result_ep);
        Request {
            w0,
            badge,
            arg,
            mem_pages,
            wiring,
            interruptible,
            prog,
            grant,
            frames,
            args_seen,
            grant_seen,
            delegated,
            presented,
            answer,
        }
    }

    /// **Lay an image request's segments into the region the shell holds for it** ([`load_image`]:
    /// one copy, hashed as it is made, the caller paying for the child's pages; the image-bound
    /// ruling of 2026-12-09 UTC). `None` for a request whose frames are not laid: one that is not
    /// an image, a `graphical_terminal` launch, an interruptible or malformed one, and an image the
    /// shell did not hold a region for, which nothing here pays for. Its views are only given up.
    fn lay_image(&mut self, req: &Request) -> Option<Result<Loaded, (u64, u64, u64)>> {
        let frames = req.frames.as_ref()?;
        let Request {
            w0,
            wiring,
            interruptible,
            ..
        } = *req;
        let buildable = wiring.image
            && !interruptible
            && !req.graphical()
            && (!wiring.directory_grant || wiring.program_arguments);
        match (buildable, req.delegated.held) {
            (true, Some((region, _))) => Some(load_image(
                frames,
                spawn_protocol::image_len(w0),
                self.c.own_ut,
                region,
            )),
            _ => {
                give_up_views(frames);
                None
            }
        }
    }

    /// Answer a `graphical_terminal` request: refuse a malformed one or a boot with no display, and
    /// otherwise build the session from its own region of the remainder pool, admitted against the
    /// graphical session's ceiling, with narrowed copies of the devices this process holds. A
    /// session that does not come up is a refused spawn, and its builder reclaims the region. See
    /// `nifeos/record:notes/system-initializer/the-spawn-service.md`.
    ///
    /// A session is built from this process's own copies alone and takes no delegated capability,
    /// so a request that delegated one is malformed and refused. The honest shell sends none: the
    /// manifest forbids `--mem`, a redirection and every pipeline operator, and declares neither
    /// `machine_statistics` nor `interruptible`. A manifest that declared one would refuse every launch.
    fn launch_graphical_terminal(&mut self, req: &Request) {
        let Channels {
            own_ut,
            boot_terminal,
            ..
        } = self.c;
        // Only the boot shell reaches here: a child's request is refused in `answer`
        // (milestone 52).
        let result_ep = req.answer;
        let graphical_terminal_capabilities = &self.c.screen;
        let Request { prog, wiring, .. } = *req;
        let malformed = prog != Some(Program::GraphicalTerminal)
            || !wiring.graphics
            || wiring.keyboard
            || req.delegated.arrived().next().is_some();
        let answer = if malformed {
            spawn_protocol::SPAWN_FAILED
        } else if graphical_terminal_capabilities.gpu.is_some()
            && (graphical_terminal_capabilities.session.is_some()
                || graphical_terminal_capabilities.has_live_driver())
        {
            // Before anything is split or reset: the last session still runs, or its region is
            // not back yet (`serve` tried at this request's start), or its drivers still run.
            spawn_protocol::SPAWN_DISPLAY_BUSY
        } else if let (Some(gpu), Some(session_ends)) = (
            graphical_terminal_capabilities.gpu,
            graphical_terminal_capabilities.session_ends,
        ) {
            let split = (|| {
                let elf = self.progs[Program::GraphicalTerminal.id() as usize].as_ref()?;
                let pool = self.c.remainder_pool?;
                let committed =
                    user_mode_runtime::memory_region_usage(pool, moho_abi::usage::COMMITTED);
                if committed < 0 {
                    return None;
                }
                self.c
                    .session_ledger
                    .admit(
                        RootSession::GraphicalTerminal,
                        committed as u64,
                        GRAPHICAL_TERMINAL_SESSION_PAGES,
                    )
                    .ok()?;
                let region = memory_region_split(pool, GRAPHICAL_TERMINAL_SESSION_PAGES).ok()?;
                Some((elf, region))
            })();
            let built = match split {
                Some((elf, region)) => build_graphical_terminal_session(
                    &GraphicalTerminalLaunch {
                        own_ut,
                        region,
                        session_ends,
                        boot_terminal,
                        result_ep,
                        gpu,
                        kbd: graphical_terminal_capabilities.keyboard,
                        program: elf,
                    },
                    graphical_terminal_capabilities,
                    &self.discipline,
                ),
                None => Err(()),
            };
            // A session that came up answers for itself; only a failure is ours to say.
            match built {
                Ok(region) => {
                    self.c.screen.session = Some(region);
                    return;
                }
                Err(()) => spawn_protocol::SPAWN_FAILED,
            }
        } else {
            spawn_protocol::SPAWN_NO_DISPLAY
        };
        send(result_ep, answer, 0, 0);
    }

    /// Decide what the request is: vouch for and parse an image, read the line's verb, and settle
    /// the one manifest and the word a refusal answers with. A vouched image is endowed from its
    /// own note, an unvouched one only for a caller that presented the run-unvouched capability and
    /// then with `program_table::UNVOUCHED_MANIFEST` (§219 D); a program with a verb table is narrowed
    /// by the line's verb. See `nifeos/record:notes/system-initializer/the-spawn-service.md`, "Images".
    fn resolve(
        &mut self,
        req: &Request,
        loaded: Option<&Result<Loaded, (u64, u64, u64)>>,
    ) -> Resolved {
        let (fs, budgets) = (self.c.fs, (self.c.own_ut, self.c.table_generations));
        let Request {
            arg,
            mem_pages,
            wiring,
            prog,
            args_seen,
            presented,
            ..
        } = *req;
        let mut unvouched = false;
        let mut refused = None;
        let mut image_manifest = None;
        let mut image_digest = None;
        let mut image_endowed = false;
        match loaded {
            None => {}
            // Nothing was hashed: the image is larger than this progenitor builds, or its frames
            // did not all arrive.
            Some(Err(words)) => refused = Some(*words),
            Some(Ok(Loaded { digest, laid })) => {
                let vouch = vouched(digest, fs, budgets, &mut self.fs_mapped);
                unvouched = vouch == program_table::Vouch::Unvouched;
                image_digest = (!unvouched).then_some(*digest);
                // An unvouched image no caller presented the proof for is answered as unvouched,
                // whatever else is wrong with it.
                if !unvouched || presented {
                    let endowed = laid.as_ref().map_err(|words| *words).and_then(|image| {
                        endowed_image(
                            image,
                            vouch,
                            arg,
                            mem_pages,
                            wiring.program_arguments,
                            self.c.kernel_version,
                        )
                    });
                    match endowed {
                        Ok(m) => {
                            image_manifest = Some(m);
                            image_endowed = true;
                        }
                        Err(words) => refused = Some(words),
                    }
                }
            }
        }
        // SAFETY: `receive_args` mapped the shell's frame read-only at `theirs`, one page, and it
        // stays mapped until the shell reclaims its frame after this request's answer.
        let args_page = args_seen.map(|theirs| unsafe {
            core::slice::from_raw_parts(theirs as *const u8, spawn_protocol::IMAGE_PAGE as usize)
        });
        // The verb is read from the shell's page before the region is split, which an installer
        // holder's manifest sizes, and checked again against the child's copy ([`copy_args`]).
        let mut verb = [0u8; moho_abi::grant::MAXIMUM_VERB_BYTES];
        let verb_len = args_page.and_then(|page| {
            let mut read = [0u8; moho_abi::grant::MAXIMUM_VERB_BYTES];
            let w = moho_abi::grant::page_verb(page, &mut read)?;
            verb[..w.len()].copy_from_slice(w);
            Some(w.len())
        });
        // **The delegation the line asked for** (milestone 911 (scripted installs grant only what
        // the owner's approval file allows)): `--within <name>` on the same page the verb was
        // read from, the grant "installer, within approval X" as the console says it. The
        // progenitor reads it when it places the installer endpoint, and the badge carries the
        // approval the name is stored under.
        let mut within = [0u8; 32];
        let within_len = args_page.and_then(|page| {
            let name = program_table::delegated_identity(page)?;
            within[..name.len()].copy_from_slice(name);
            Some(name.len())
        });
        let manifest = if wiring.image {
            image_manifest
        } else {
            let verb = verb_len.map(|n| &verb[..n]);
            prog.map(|p| p.narrowed_by_verb(&p.manifest(), verb))
        };
        let failure = if unvouched && !presented {
            (spawn_protocol::SPAWN_UNVOUCHED, 0, 0)
        } else if !wiring.image && prog.is_some_and(|p| self.absent[p.id() as usize]) {
            (spawn_protocol::SPAWN_NOT_IN_IMAGE, 0, 0)
        } else if let Some(words) = refused {
            words
        } else {
            (spawn_protocol::SPAWN_FAILED, 0, 0)
        };
        Resolved {
            manifest,
            failure,
            image_endowed,
            image_digest,
            verb,
            verb_len,
            within,
            within_len,
        }
    }
}
