//! The spawn service: `spawn_service`, the loop `boot` ends in, which serves the shell's `run`
//! requests forever, with the caretaker, channel and file-service shapes it carries. Its design is
//! `nifeos/record:notes/system-initializer.md`, "The spawn service".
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
/// remaining authority *is*: two channels, one supervision endpoint it only ever delegates from, and
/// two bounded budgets. The root construction budget is deliberately not in here; it is gone.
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
    pub(super) catalogue: &'static str,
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
    /// services leave the kernel)), `(badge, w0, w1)`: whatever came while the progenitor waited for
    /// the file service to be ready, taken first, as if it had come now.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
    pub(super) early: [Option<(u64, u64, u64)>; EARLY_MAXIMUM],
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
    for (badge, w0, w1) in service.c.early.into_iter().flatten() {
        service.spawn.take_early(badge, w0, w1);
    }
    loop {
        service.serve();
    }
}

/// What the spawn service loop carries from one request to the next: the progenitor's remaining
/// authority, the boot's measured images, and the two pieces of state a request can change.
struct Service<'a> {
    c: Channels,
    progs: &'a [Option<static_elf::Elf<'a>>; program_table::PROGRAM_COUNT],
    absent: &'a [bool; program_table::PROGRAM_COUNT],
    care: Caretakers,
    discipline: SessionDiscipline,
    fs_scoped: bool,
    /// Whether the file page is mapped here yet, for the installed-programs table (first image
    /// request).
    fs_mapped: bool,
    /// Whether the second mounted tree's pool is mapped here yet, for zeroing a window between jobs.
    disk_mapped: bool,
    /// The spawn endpoint, its reaped messages, and the windows they free (milestone 685 (a job is
    /// finished when its memory is back)).
    spawn: SpawnEndpoint,
}

/// A directory grant's two data messages: the caretaker's words, then the child's.
type GrantWords = ((u64, u64, u64), (u64, u64, u64));

/// One spawn request as read off the endpoint, in protocol order: its words, its data messages,
/// its frames, and every capability the shell delegated with it.
struct Request {
    w0: u64,
    badge: u64,
    arg: u64,
    mem_pages: u64,
    wiring: spawn_protocol::Wiring,
    interruptible: bool,
    prog: Option<Program>,
    grant: Option<GrantWords>,
    frames: Option<Frames>,
    args_seen: Option<u64>,
    /// A directory grant's page as the shell sent it, mapped read-only (`spawn_protocol::DIRECTORY_GRANT_BIT`).
    grant_seen: Option<u64>,
    delegated: Delegated,
    presented: bool,
    /// **Where this request is answered** (milestone 52): the boot shell's result endpoint for the
    /// unbadged shell, and an isolated child's own for the programs it runs. Every answer a job's
    /// output, a spawn's failure and a death reach goes here, so a child's jobs never write on the
    /// endpoint its parent is waiting on.
    answer: u64,
}

impl Request {
    /// Whether this request routes to [`Service::launch_graphical_terminal`]: either half alone
    /// routes there as well, to be refused rather than half-endowed.
    fn graphical(&self) -> bool {
        self.wiring.graphics || self.prog == Some(Program::GraphicalTerminal)
    }
}

/// The capabilities the shell delegated with a request, each `None` when it was not promised or
/// did not arrive.
struct Delegated {
    job_ut: Option<u64>,
    job_fr: Option<u64>,
    /// A held job's region and the endpoint its exit arrives on (milestone 933 (every job is built the way a supervised job is)), both the shell's
    /// own; `None` when the request did not promise them or they did not arrive.
    held: Option<(u64, u64)>,
    /// The shell's budget narrowed to `ENUMERATE`, for a held job whose program declares a share
    /// view (`spawn_protocol::held_shares`), in place of the progenitor's pool.
    share: Option<u64>,
    sink: Option<u64>,
    source: Option<u64>,
    diagnostics: Option<u64>,
    screen: Option<u64>,
    budget: Option<u64>,
    machine_page: Option<u64>,
}

impl Delegated {
    /// Every capability that arrived, in protocol order.
    fn arrived(&self) -> impl Iterator<Item = u64> {
        [
            self.job_ut,
            self.job_fr,
            self.held.map(|(region, _)| region),
            self.held.map(|(_, exit)| exit),
            self.share,
            self.sink,
            self.source,
            self.diagnostics,
            self.screen,
            self.budget,
            self.machine_page,
        ]
        .into_iter()
        .flatten()
    }

    /// Delete the progenitor's copy of each, built or not: the child and the shell hold their
    /// own, and the progenitor's table must not fill across a long session.
    fn release(&self) {
        for s in self.arrived() {
            capability_delete(s);
        }
    }
}

/// What a request resolved to before anything is built: the one manifest, the word a refusal
/// answers with, whether an image was endowed, and the verb read from its argv.
struct Resolved {
    manifest: Option<moho_abi::grant::Manifest>,
    /// The reply a job that is not built answers with: a sentinel and the two words it carries.
    failure: (u64, u64, u64),
    /// **The image was laid and endowed**, so the job is built from it.
    image_endowed: bool,
    /// The digest of an image the live generation vouched for, which its zone grants are keyed on
    /// (milestone 892).
    image_digest: Option<measured_boot::Digest>,
    verb: [u8; moho_abi::grant::MAXIMUM_VERB_BYTES],
    verb_len: Option<usize>,
    /// **The approval a delegated line asked to act within** (milestone 911 (scripted installs
    /// grant only what the owner's approval file allows)), as the line's `--within <name>` said.
    within: [u8; 32],
    within_len: Option<usize>,
}

impl Resolved {
    /// The verb the line's argv carried, if it carried one.
    fn verb(&self) -> Option<&[u8]> {
        self.verb_len.map(|n| &self.verb[..n])
    }
}

/// The authorities a manifest declares that nothing on a command line can designate.
#[derive(Clone, Copy)]
struct Wants {
    clock: bool,
    domain: bool,
    config: bool,
    entropy: bool,
    network: bool,
    machine: bool,
    share: bool,
    reboot: bool,
    sync: bool,
    console_input: bool,
}

impl Wants {
    /// Read each declaration from the program's own manifest, never from the request: a person
    /// designates none of these, so no bit on the wire carries them. See
    /// nifeos/record:notes/system-initializer/the-spawn-service.md, "What a manifest declares that no command line can".
    fn of(manifest: Option<moho_abi::grant::Manifest>) -> Wants {
        let wants_clock = manifest.is_some_and(|m| m.clock);
        let wants_domain = manifest.is_some_and(|m| m.domain);
        let wants_config = manifest.is_some_and(|m| m.configuration);
        let wants_entropy = manifest.is_some_and(|m| m.entropy);
        let wants_network = manifest.is_some_and(|m| m.network);
        let wants_machine = manifest.is_some_and(|m| m.machine_statistics);
        let wants_share = manifest.is_some_and(|m| m.job_budget);
        // `program_table::image_can_carry` keeps this off every image, so only the built-in `reboot`.
        let wants_reboot = manifest.is_some_and(|m| m.reboot);
        let wants_sync = manifest.is_some_and(|m| m.sync);
        Wants {
            clock: wants_clock,
            domain: wants_domain,
            config: wants_config,
            entropy: wants_entropy,
            network: wants_network,
            machine: wants_machine,
            share: wants_share,
            reboot: wants_reboot,
            sync: wants_sync,
            console_input: manifest.is_some_and(|m| m.console_input),
        }
    }
}

/// A package manager's installer and reply endpoints, its catalog page, and whether each of the
/// two that its manifest declared failed.
type PackageParts = (Option<(u64, u64)>, Option<u64>, bool, bool);

/// What a `std` child is placed beyond [`Wants`]: its argv page, installer endpoints, catalog page,
/// resolver badges, index sources page, standard input and the line's input stream.
type StdParts = (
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
struct DirWiring {
    label: u64,
    window: Option<u64>,
    channel: Option<Fs>,
    narrowed: Option<u64>,
    dir_failed: bool,
    sync_ep: Option<u64>,
    sync_failed: bool,
    /// Whether `narrowed` is the machine's index store rather than a directory the line named
    /// (milestone 801 (packages over the internet)).
    index_store: bool,
    /// Whether `window` is the second mounted tree's (milestone 834) rather than the file
    /// service's, which is the pool it goes back to.
    mounted: bool,
}

/// A native child's endowment: its in-order capabilities, its named slots, and its mappings.
struct NativeEndowment {
    in_order: [(u64, u64); 6],
    n: usize,
    placed_buf: [(u64, u64, u64); 9],
    placed_n: usize,
    map_buf: [(u64, u64, u64); 4],
    map_n: usize,
}

/// What a normal job holds that the progenitor must give back or delete once it has started (or
/// failed to): everything [`Service::finish_job`] tidies.
struct JobLeftovers {
    /// A held job's `ThreadControlBlock`, kept by [`Retention::Requester`] to hand to the shell
    /// after a good answer, or to delete after a bad one (milestone 933).
    tcb: Option<u64>,
    dir: DirWiring,
    installer: Option<(u64, u64)>,
    /// The badged copies of the resolver's endpoint the child was placed, one per zone (milestone
    /// 892).
    resolvers: Resolvers,
    /// The badged copy of the terminal endpoint the child was placed as its stdin (milestone 892).
    stdin: Option<u64>,
    catalog_page: Option<u64>,
    /// The child's copy of the image's index sources (milestone 801).
    sources_page: Option<u64>,
    args_page: Option<u64>,
    region: Option<u64>,
    labeled: Option<u64>,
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
        // its pages are in the job pool before anything is split from it. Its answer is read
        // again by a launch, which a session still held refuses.
        self.c.screen.retire_ended_session();
        // **An isolated child's last word** (milestone 52): its status, which is its parent's
        // answer. Asked first, because it is a whole request in one message: the child sends it and
        // exits, and nothing else it sends wears this badge.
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
                (own_ut, table_generations, fs, self.c.catalogue),
                &mut self.fs_mapped,
            );
            return;
        }
        // The shell says a job it held is gone (milestone 933): its window, resolver grants and
        // installer reply are free from now on, as `job_undertaker`'s message makes them. Nothing
        // is answered, and nothing else is read.
        if let Some(label) = spawn_protocol::released_label(w0, w2) {
            self.spawn.reaped(label);
            return;
        }
        // An isolated child's request is answered where that child reads, not on the endpoint its
        // parent is waiting on (milestone 52).
        let answer_ep = self.spawn.answer_for(badge, result_ep).unwrap_or(result_ep);
        // An edit to the installed-programs table, not a spawn: asked first, because under this bit
        // no other bit of word 2 means anything.
        if let Some(verb) = spawn_protocol::activation(w1, w2) {
            let answer = activate(
                verb,
                w0,
                &mut self.spawn,
                &Activating {
                    own_ut,
                    table_generations,
                    fs,
                    catalog: self.c.catalogue,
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
            send(answer_ep, r0, r1, r2);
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
        // **The isolated child** (milestone 52, DECISIONS §160): its own builder, because it is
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

        let delegated = receive_delegated(spawn, wiring, (mem_pages, prog));
        // The run-unvouched proof (§219 gate D2) is the last message of any request that claimed it,
        // taken whether or not this one needs it so the caller's `SEND` never waits.
        let presented = wiring.run_unvouched && {
            receive(run_unvouched);
            true
        };
        let answer = spawn
            .answer_for(badge, self.c.result_ep)
            .unwrap_or(self.c.result_ep);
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
    /// otherwise build the session from its own region of the job pool, with narrowed copies of the
    /// devices this process holds. A session that does not come up is a refused spawn, and its
    /// builder reclaims the region. See `nifeos/record:notes/system-initializer/the-spawn-service.md`.
    ///
    /// A session is built from this process's own copies alone and takes no delegated capability,
    /// so a request that delegated one is malformed and refused. The honest shell sends none: the
    /// manifest forbids `--mem`, a redirection and every pipeline operator, and declares neither
    /// `machine_statistics` nor `interruptible`. A manifest that declared one would refuse every launch.
    fn launch_graphical_terminal(&mut self, req: &Request) {
        let Channels {
            own_ut,
            jobs_ut,
            boot_terminal,
            ..
        } = self.c;
        // A child never launches one (its request is refused above); the endpoint is the
        // requester's either way (milestone 52).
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
            let built = match (
                self.progs[Program::GraphicalTerminal.id() as usize].as_ref(),
                self.spawn.split(jobs_ut, GRAPHICAL_TERMINAL_SESSION_PAGES),
            ) {
                (Some(elf), Some(region)) => build_graphical_terminal_session(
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
                _ => Err(()),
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

    /// Build and start an interruptible job from the shell's own job untyped, and answer it.
    fn spawn_interruptible(&self, req: &Request, elf: Option<&static_elf::Elf>, failure: u64) {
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
    fn spawn_job(&mut self, req: &Request, job: &Resolved, program: Option<Buildable>) {
        let own_ut = self.c.own_ut;
        let manifest = job.manifest;
        let wants = Wants::of(manifest);
        // The region comes before any grant: a directory grant's caretaker is built from the same
        // region as the program it serves (§92 (a caretaker is supervised by the client it serves)).
        let std_layout =
            manifest.is_some_and(|m| m.startup == moho_abi::grant::StartupContract::Std);
        let wants_installer = manifest.is_some_and(|m| m.installer);
        let (region, held_misfit) = self.job_region(req, manifest, (std_layout, wants_installer));
        // The index store (milestone 801 (packages over the internet), ruling I2) takes the `std`
        // layout's one directory slot, so only a line that named none, on the owner's console.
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

    /// **Build and start the isolated child shell `swish -c` asks for** (milestone 52, DECISIONS
    /// §160 (what a subshell copies)), and answer its parent nothing: the child's own status is the
    /// parent's answer, and a child reaped without one is answered by
    /// [`SpawnEndpoint::reaped`].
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
    fn spawn_shell_child(&mut self, req: &Request) {
        let Channels {
            own_ut,
            jobs_ut,
            term_sink,
            spawn_ep,
            fs,
            ..
        } = self.c;
        let Request { wiring, .. } = *req;
        let (Some(program), Some(words)) =
            (self.progs[Program::Swish.id() as usize].as_ref(), req.grant)
        else {
            self.refuse_shell_child(req, NOT_A_CHILD_REQUEST);
            return;
        };
        // **Only the boot shell isolates**, and only with this request: its role word, its budget,
        // and a directory and a line. Nothing else may ride along, since what the child holds is
        // written here and not planned from what the request asked for.
        let shaped = req.badge == 0
            && req.prog == Some(Program::Swish)
            && !wiring.interruptible
            && !wiring.held
            && !wiring.sink
            && !wiring.source
            && !wiring.screen
            && !wiring.graphics
            && !wiring.image
            && !wiring.machine
            && wiring.directory_grant
            && wiring.program_arguments
            && words.1.0 == spawn_protocol::SHELL_CHILD_ROLE
            && req.mem_pages == spawn_protocol::SHELL_CHILD_BUDGET_PAGES
            && req.args_seen.is_some()
            && req.grant_seen.is_some()
            && req.delegated.budget.is_some()
            && term_sink.is_some()
            && fs.is_some()
            && self.spawn.has_child_room();
        if !shaped {
            self.refuse_shell_child(req, NOT_A_CHILD_REQUEST);
            return;
        }
        // **The route is reserved before anything is built**, so a child that starts is always one
        // this service can answer for. `fill_child` gives it the result endpoint below.
        let label = self.spawn.label();
        let below_root = req
            .grant_seen
            .and_then(ShellGrant::read)
            .is_some_and(|p| !p.name().is_empty());
        // The room was checked above and only a reap takes an entry, so this cannot fail; a
        // `false` here is answered rather than asserted, because a trap would take the prompt down.
        if !self.spawn.hold_child(label, req.answer, below_root) {
            self.refuse_shell_child(req, NO_ROOM_FOR_A_SHELL);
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
        let Some(region) = self.spawn.split(jobs_ut, shell_child_region_pages(program)) else {
            give_up(self, None, NO_ROOM_FOR_A_SHELL);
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
        // Its directory, wired exactly as a job's own grant is (`§92 (a caretaker is supervised by
        // the client it serves)`): the caretaker is built in the child's region, so the child's one
        // reap ends both.
        let dir = self.wire_directory(req, None, Some(region), label, (false, None));
        let args = req
            .args_seen
            .and_then(|theirs| copy_args(own_ut, region, theirs, |_| true));
        let spawn_copy = badged(spawn_ep, spawn_protocol::shell_request_badge(label)).ok();
        let status_copy = badged(spawn_ep, spawn_protocol::shell_status_badge(label)).ok();
        let fault = self.supervision(req, label);
        let budget = req.delegated.budget;
        let built = match (
            dir.narrowed,
            args,
            spawn_copy,
            status_copy,
            fault,
            (budget, term_sink, dir.channel),
        ) {
            (
                Some(directory),
                Some(args),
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
                        args,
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
                build_child(
                    own_ut,
                    region,
                    program,
                    &ChildEndowment {
                        capabilities: &[
                            (sink, moho_abi::rights::WRITE),
                            (spawn_copy, moho_abi::rights::WRITE),
                            (inner, moho_abi::rights::READ),
                            (budget, moho_abi::rights::ALL),
                            (directory, moho_abi::rights::WRITE),
                            (status_copy, moho_abi::rights::WRITE),
                        ],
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
        // Its own `START` words, as its parent wrote them: the role this service built it in, then
        // the rights its directory carries.
        let started =
            built.is_some_and(|child| start_child(child, words.1.0, words.1.1, words.1.2));
        // Every capability that was only the means of building goes now: the child holds its own
        // copies of what it was given.
        for copy in [spawn_copy, status_copy, args, fault].into_iter().flatten() {
            capability_delete(copy);
        }
        for endpoint in [dir.narrowed, dir.sync_ep].into_iter().flatten() {
            capability_delete(endpoint);
        }
        if let Some(channel) = dir.channel {
            capability_delete(channel.page);
            if dir.narrowed != Some(channel.ep) {
                capability_delete(channel.ep);
            }
        }
        if !started {
            if let Some(w) = dir.window {
                self.spawn.release(w);
            }
            give_up(self, Some(region), COULD_NOT_BUILD_THE_CHILD);
            return;
        }
        // **The region's capability leaves our table and the child keeps its pages**: a job's
        // region is the same (milestone 933), and the reap that ends the child's last object is
        // what returns them.
        capability_delete(region);
    }

    /// **Say why `req`'s isolated child was not built, and answer its parent**: the reason on the
    /// terminal's sink, then [`spawn_protocol::SHELL_CHILD_FAILED`], which is the word its parent is
    /// parked on (milestone 52). For the refusals that happen before there is a child to answer for.
    fn refuse_shell_child(&self, req: &Request, why: &[u8]) {
        self.say_refusal(why);
        send(req.answer, spawn_protocol::SHELL_CHILD_FAILED, 0, 0);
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

    /// **A job's region, and whether the request asked for what a held job cannot have.** A held
    /// job is built from the shell's region (milestone 933 (every job is built the way a supervised
    /// job is)), which the progenitor neither carves nor reclaims once the job runs; an image and an
    /// installer holder are held too, the caller paying for both (ruled 2026-12-09 UTC). A quiet
    /// job's output goes to a sink this boot may not have; the honest shell does not ask for one
    /// then, and the build refuses it, with the shell's region given back.
    fn job_region(
        &mut self,
        req: &Request,
        manifest: Option<moho_abi::grant::Manifest>,
        (std_layout, wants_installer): (bool, bool),
    ) -> (Option<u64>, bool) {
        let held_region = req.delegated.held.map(|(region, _)| region);
        let misfit = req.wiring.held
            && (held_region.is_none() || (req.wiring.screen && self.c.term_sink.is_none()));
        let region = match (held_region, req.wiring.held) {
            (Some(held), _) => Some(held),
            (None, true) => None,
            (None, false) => self.split_job_region(req, manifest, (std_layout, wants_installer)),
        };
        (region, misfit)
    }

    /// **The console input of a `std` job that declares it, and whether it went without.** A
    /// quiet job's keystrokes are its session's, so it gets none.
    fn console_input(&self, req: &Request, wants: &Wants, std_layout: bool) -> (Option<u64>, bool) {
        let quiet = req.delegated.screen.is_some() || (req.wiring.held && req.wiring.screen);
        let wants_stdin = std_layout && wants.console_input && !quiet;
        let badge = u64::from(moho_abi::terminal::Badge::STDIN);
        let stdin = wants_stdin
            .then(|| badged(self.c.boot_terminal, badge).ok())
            .flatten();
        (stdin, wants_stdin && stdin.is_none())
    }

    /// **The job's supervision capability: `deaths` badged with its label** (§148 (resolves by
    /// asking the kernel)). No label, no build: a job not recognized at its reap would hold its
    /// window for the rest of the boot. A held job is supervised on the shell's endpoint, with the
    /// same label. `None` for a screen-narrowed job, whose supervisor is the shell's own.
    fn supervision(&self, req: &Request, label: u64) -> Option<u64> {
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

    /// **The installer endpoint and the catalog page a job gets**, and whether either failed: a
    /// line that asked to act within an approval gets the same endpoint badged with that
    /// approval's id, minted for the name here so the store's file is found per request. The
    /// owner's console alone places it, as the plain one is (milestone 911 (scripted installs
    /// grant only what the owner's approval file allows)).
    fn installer_endpoint(
        &mut self,
        req: &Request,
        job: &Resolved,
        manifest: Option<moho_abi::grant::Manifest>,
        region: Option<u64>,
        (std_layout, wants_installer): (bool, bool),
        label: u64,
    ) -> PackageParts {
        let delegated = job
            .within_len
            .map(|len| self.spawn.approval_id_for(&job.within[..len]));
        self.package_parts(
            req,
            manifest,
            region,
            (std_layout, wants_installer),
            label,
            delegated,
        )
    }

    /// Make a package manager's installer endpoint and reply endpoint, and its copy of the
    /// image's catalog, each only when its manifest declares it; and say whether either failed.
    /// The installer is placed only for the owner's console, in the `std` layout (§270 (a package
    /// manager holds an installer endpoint, not the spawn endpoint)); see
    /// `nifeos/record:notes/system-initializer/the-spawn-service.md`.
    fn package_parts(
        &mut self,
        req: &Request,
        manifest: Option<moho_abi::grant::Manifest>,
        region: Option<u64>,
        (std_layout, wants_installer): (bool, bool),
        label: u64,
        delegated: Option<u64>,
    ) -> PackageParts {
        let Channels {
            own_ut, spawn_ep, ..
        } = self.c;
        let wants_catalog = manifest.is_some_and(|m| m.catalog);
        let (installer, catalog_page) = match (std_layout, region) {
            (true, Some(r)) => package_manager_parts(
                r,
                (
                    wants_installer && req.badge == 0 && self.spawn.has_reply_room(),
                    wants_catalog,
                ),
                (spawn_ep, label),
                own_ut,
                self.c.catalogue,
                delegated,
            ),
            _ => (None, None),
        };
        let installer_failed = wants_installer && installer.is_none();
        let catalog_failed = wants_catalog && catalog_page.is_none();
        (installer, catalog_page, installer_failed, catalog_failed)
    }

    /// **The capability a directory grant hands the job**: the file server's badged endpoint when
    /// it binds the directory itself, or a caretaker over the bound or plain channel otherwise.
    /// `None` when the grant asked for one and none could be built. Split out of
    /// [`Self::wire_directory`], which picks the channel this narrows.
    fn narrow(
        (own_ut, care): (u64, &Caretakers),
        directory_grant: bool,
        (bound, channel): (Option<Fs>, Option<Fs>),
        (region, grant, page): (Option<u64>, Option<GrantWords>, Option<&ShellGrant>),
        manifest: Option<moho_abi::grant::Manifest>,
    ) -> Option<u64> {
        if let Some(b) = bound {
            match (page.filter(|p| p.is_set()), region, grant) {
                // The job holds the file server's own endpoint, badged and bound: no caretaker.
                // That is a whole directory, and also the index store, whose job sent no page.
                (None, ..) => Some(b.ep),
                // **A set of names is served over the bound channel**: the badge is bound to the
                // whole directory and the set is what narrows it, so `fs_nameset_caretaker` sits
                // between, its page naming no directory, which tells it the bound root is its
                // directory and there is nothing to descend into.
                (Some(p), Some(r), Some((care_words, _))) => {
                    build_grant(own_ut, r, b, care, care_words, (b"", p.set()), manifest)
                }
                _ => None,
            }
        } else if directory_grant {
            match (region, channel, grant, page) {
                (Some(r), Some(ch), Some((care_words, _)), Some(p)) => build_grant(
                    own_ut,
                    r,
                    ch,
                    care,
                    care_words,
                    (p.name(), p.set()),
                    manifest,
                ),
                _ => None,
            }
        } else {
            None
        }
    }

    /// Wire a normal job's directory grant and sync-only grant: take its label and window, bind a
    /// badge where the server enforces grants itself or build a caretaker otherwise, and say whether
    /// a declared grant failed. The window is held until the job's reap. See
    /// `nifeos/record:notes/system-initializer/the-spawn-service.md`, "A normal job's region and grants".
    fn wire_directory(
        &mut self,
        req: &Request,
        manifest: Option<moho_abi::grant::Manifest>,
        region: Option<u64>,
        label: u64,
        (wants_sync, store): (bool, Option<ActivationGrant>),
    ) -> DirWiring {
        let Channels {
            own_ut, fs, disk, ..
        } = self.c;
        let Request {
            wiring,
            grant,
            grant_seen,
            ..
        } = *req;
        // **The grant's page, read once**: the directory's name and the set. A page that does not
        // decode, or whose set disagrees with `NAMESET_BIT`, leaves the grant unbuilt, and the
        // spawn is refused below.
        let page = grant_seen
            .and_then(ShellGrant::read)
            .filter(|p| p.is_set() == wiring.nameset);
        // A grant in the second mounted tree is a caretaker over its own pool, never a bound badge:
        // that server enforces no subtree.
        if let (true, Some((care_words, _)), Some(tree), Some(p)) =
            (wiring.directory_grant, grant, disk, page.as_ref())
            && let Some(rest) = spawn_protocol::in_mounted_tree(p.name())
        {
            return self.wire_mounted(
                manifest,
                region,
                tree,
                (care_words, rest, p.set()),
                (label, wants_sync),
            );
        }
        let spawn = &mut self.spawn;
        // Only a server that enforces bindings itself can bind the index store: its path is longer
        // than a caretaker's name.
        let index_store = !wiring.directory_grant && self.fs_scoped && store.is_some();
        // A sync-only grant takes a window too, bound sync-only and held until the reap.
        let window = if (wiring.directory_grant || wants_sync || index_store) && fs.is_some() {
            spawn.until_reaped(|s| s.windows.take(label))
        } else {
            None
        };
        let bound = match (index_store, fs, store, window) {
            (true, Some(f), Some(store), Some(w)) => bound_index_store(
                f,
                (&mut spawn.windows, w),
                own_ut,
                &mut self.fs_mapped,
                store,
            ),
            _ => None,
        };
        let bound = match (
            wiring.directory_grant && self.fs_scoped,
            fs,
            grant,
            window,
            page.as_ref(),
        ) {
            _ if bound.is_some() => bound,
            (true, Some(f), Some((care_words, _)), Some(w), Some(p)) => bind_directory(
                f,
                (&mut spawn.windows, w),
                (own_ut, &mut self.fs_mapped),
                (care_words, p),
            ),
            _ => None,
        };
        let channel = match (bound, fs, window) {
            (Some(b), ..) => Some(b),
            (None, Some(f), Some(w)) if wiring.directory_grant => {
                job_channel(f, w, own_ut, &mut self.fs_mapped)
            }
            _ => None,
        };
        let narrowed = Self::narrow(
            (own_ut, &self.care),
            wiring.directory_grant,
            (bound, channel),
            (region, grant, page.as_ref()),
            manifest,
        );
        // A directory grant that produced no capability refuses the spawn: a program told to act on
        // something and holding nothing is the one outcome this model must never trade away.
        let dir_failed = wiring.directory_grant && narrowed.is_none();
        // The window's badge bound by `file_system::Operation::BIND_SYNC`, so the server answers `SYNC` alone; no page,
        // since a sync carries no bytes. `reboot` must not start unable to sync when there is a
        // filesystem, and with none the slot is left empty.
        let sync_ep = match (wants_sync && self.fs_scoped, fs, window) {
            (true, Some(f), Some(w)) => {
                bind_sync_only(f, &mut spawn.windows, w, own_ut, &mut self.fs_mapped)
            }
            _ => None,
        };
        let sync_failed = wants_sync && fs.is_some() && sync_ep.is_none();
        DirWiring {
            label,
            window,
            channel,
            narrowed,
            dir_failed,
            sync_ep,
            sync_failed,
            // The sources page goes with the store alone, not with `activation/`.
            index_store: matches!(store, Some(ActivationGrant::IndexStore(_))) && bound.is_some(),
            mounted: false,
        }
    }

    /// [`Service::wire_directory`] for a grant in the second mounted tree: the job's window of the
    /// disk tree's pool, the disk tree's endpoint badged with it, and a caretaker over that.
    fn wire_mounted(
        &mut self,
        manifest: Option<moho_abi::grant::Manifest>,
        region: Option<u64>,
        tree: Fs,
        (care_words, name, set): ((u64, u64, u64), &[u8], &[u8]),
        (label, wants_sync): (u64, bool),
    ) -> DirWiring {
        let own_ut = self.c.own_ut;
        let window = self.spawn.until_reaped(|s| s.disk_windows.take(label));
        let channel =
            window.and_then(|w| mounted_job_channel(tree, w, own_ut, &mut self.disk_mapped));
        let narrowed = match (region, channel) {
            (Some(r), Some(ch)) => {
                build_grant(own_ut, r, ch, &self.care, care_words, (name, set), manifest)
            }
            _ => None,
        };
        DirWiring {
            label,
            window,
            channel,
            dir_failed: narrowed.is_none(),
            narrowed,
            sync_ep: None,
            // A program that must be able to sync is not started without it, as on the first tree.
            sync_failed: wants_sync && self.c.fs.is_some(),
            index_store: false,
            mounted: true,
        }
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

    /// Lay out a native child's endowment: its in-order slots, its named slots, and its mappings.
    /// Slot 0 is the output, or a directory grant's endpoint with the output at slot 1; then the
    /// clock, the configuration page, the source and the budget. See
    /// `nifeos/record:notes/system-initializer/the-child-layouts.md`, "The native layout".
    fn native_endowment(
        &self,
        req: &Request,
        manifest: Option<moho_abi::grant::Manifest>,
        wants: &Wants,
        dir: &DirWiring,
        out: (u64, u64),
    ) -> NativeEndowment {
        let Channels {
            clock_page,
            config_page,
            ..
        } = self.c;
        let narrowed = dir.narrowed;
        // Sized for what the fields allow: two for a directory grant, one each for the rest.
        let mut capabilities = [out; 6];
        let mut n = 1usize;
        if let Some(dir_ep) = narrowed {
            capabilities[0] = (dir_ep, moho_abi::rights::WRITE);
            capabilities[1] = out;
            n = 2;
        }
        // The clock and configuration page come before the source and budget, so each is slot 1;
        // that holds only while no manifest declares one with an input (notes/pipes.md's BUGS).
        if wants.clock {
            capabilities[n] = (clock_page, moho_abi::rights::READ);
            n += 1;
        }
        if wants.config {
            capabilities[n] = (config_page, moho_abi::rights::READ);
            n += 1;
        }
        if let Some(src) = req.delegated.source {
            // `READ` only, so a pipe's reader cannot write back up its own input.
            capabilities[n] = (src, moho_abi::rights::READ);
            n += 1;
        }
        if let Some(b) = req.delegated.budget {
            // `SPEND_ONLY`, so nothing retyped from it can be lent (milestone 824 (a retype mints no
            // right its budget lacks)); a network holder lends the stack a page per socket from it.
            let rights = if wants.network {
                moho_abi::rights::ALL
            } else {
                moho_abi::rights::SPEND_ONLY
            };
            capabilities[n] = (b, rights);
            n += 1;
        }
        let (placed_buf, placed_n) = self.named_slots(req, manifest, wants, dir.sync_ep);
        let (map_buf, map_n) = self.native_maps(req, wants, dir);
        NativeEndowment {
            in_order: capabilities,
            n,
            placed_buf,
            placed_n,
            map_buf,
            map_n,
        }
    }

    /// Place a native child's named slots: the second stream, the domain, entropy, the network,
    /// the machine and share views, reboot, the board's PMIC route and sync, each where its manifest says and with the
    /// narrowest right that serves it. The slots and why each right is the one given are in
    /// `nifeos/record:notes/system-initializer/the-child-layouts.md`, "The native layout".
    fn named_slots(
        &self,
        req: &Request,
        manifest: Option<moho_abi::grant::Manifest>,
        wants: &Wants,
        sync_ep: Option<u64>,
    ) -> ([(u64, u64, u64); 9], usize) {
        let Channels {
            deaths,
            jobs_ut,
            term_sink,
            entropy,
            network,
            reboot,
            power_management_chip_route,
            ..
        } = self.c;
        let diag_slot = manifest.and_then(|m| m.output.diagnostics_slot());
        // With no `2>` on the line the second stream goes to the terminal's own sink (§67 (a
        // program's second stream is a declaration, not a number)).
        let default_diag = term_sink.filter(|_| diag_slot.is_some());
        let mut placed_buf = [(0u64, 0u64, 0u64); 9];
        let mut placed_n = 0usize;
        if let (Some(ep), Some(slot)) = (req.delegated.diagnostics.or(default_diag), diag_slot) {
            placed_buf[placed_n] = (slot, ep, moho_abi::rights::WRITE);
            placed_n += 1;
        }
        if wants.domain {
            // `ENUMERATE` alone: `READ` would also grant `RECEIVE` and `REAP` on `deaths`. A held
            // job's domain is its shell's: the threads of the jobs that shell holds, itself among
            // them, since the progenitor's `deaths` holds none of them (milestone 933).
            let domain = req.delegated.held.map_or(deaths, |(_, exit)| exit);
            placed_buf[placed_n] = (
                moho_abi::grant::DOMAIN_SLOT,
                domain,
                moho_abi::rights::ENUMERATE,
            );
            placed_n += 1;
        }
        // `WRITE` alone, the right to `CALL`: `READ` would let it take another client's request,
        // and `GRANT` would let it hand the service on. The network's slot is narrowed the same way.
        if let (true, Some(ep)) = (wants.entropy, entropy) {
            placed_buf[placed_n] = (moho_abi::grant::ENTROPY_SLOT, ep, moho_abi::rights::WRITE);
            placed_n += 1;
        }
        if let (true, Some(ep)) = (wants.network, network) {
            placed_buf[placed_n] = (moho_abi::grant::NETWORK_SLOT, ep, moho_abi::rights::WRITE);
            placed_n += 1;
        }
        // The job pool with `ENUMERATE` alone answers `moho_abi::memory_region::USAGE` and nothing that
        // spends, splits or destroys.
        if let (true, Some(page)) = (wants.machine, req.delegated.machine_page) {
            placed_buf[placed_n] = (moho_abi::grant::MACHINE_SLOT, page, moho_abi::rights::READ);
            placed_n += 1;
        }
        if wants.share {
            // A held job's share is the shell's budget, which its regions are split from; every
            // other job's is the progenitor's pool.
            let share = req.delegated.share.unwrap_or(jobs_ut);
            placed_buf[placed_n] = (
                moho_abi::grant::SHARE_SLOT,
                share,
                moho_abi::rights::ENUMERATE,
            );
            placed_n += 1;
        }
        // `WRITE` alone: the child can invoke the reboot object and cannot hand it on.
        if let (true, Some(r)) = (wants.reboot, reboot) {
            placed_buf[placed_n] = (moho_abi::grant::REBOOT_SLOT, r, moho_abi::rights::WRITE);
            placed_n += 1;
        }
        // `WRITE` alone, the right to `CALL` the route, under the same declaration: the route
        // restarts the board and does nothing else.
        if let (true, Some(route)) = (wants.reboot, power_management_chip_route) {
            placed_buf[placed_n] = (
                moho_abi::grant::POWER_MANAGEMENT_CHIP_ROUTE_SLOT,
                route,
                moho_abi::rights::WRITE,
            );
            placed_n += 1;
        }
        if let Some(f) = sync_ep {
            placed_buf[placed_n] = (moho_abi::grant::SYNC_SLOT, f, moho_abi::rights::WRITE);
            placed_n += 1;
        }
        (placed_buf, placed_n)
    }

    /// List the pages a native child maps: the directory grant's page, the clock, the
    /// configuration page and the machine statistics page, each only when it was asked for. Each is
    /// a page this process holds and only maps, so the child's reclaim leaves it alone.
    fn native_maps(
        &self,
        req: &Request,
        wants: &Wants,
        dir: &DirWiring,
    ) -> ([(u64, u64, u64); 4], usize) {
        let Channels {
            clock_page,
            config_page,
            ..
        } = self.c;
        let clock_map = [(
            CHILD_CLOCK_VA,
            clock_page,
            moho_abi::address_space::MAP_READ_ONLY,
        )];
        let config_map = [(
            CHILD_CONFIG_VA,
            config_page,
            moho_abi::address_space::MAP_READ_ONLY,
        )];
        // One page for program, caretaker and file server, sound because every request on both hops
        // is a blocking `CALL`: the program is parked in its own call while the caretaker uses it.
        let dir_map = [(
            FS_CLIENT_PAGE_VA,
            dir.channel.map_or(0, |f| f.page),
            moho_abi::address_space::MAP_READ_WRITE,
        )];
        let mut map_buf = [(0u64, 0u64, 0u64); 4];
        let mut map_n = 0usize;
        if dir.narrowed.is_some() {
            map_buf[map_n] = dir_map[0];
            map_n += 1;
        }
        if wants.clock {
            map_buf[map_n] = clock_map[0];
            map_n += 1;
        }
        if wants.config {
            map_buf[map_n] = config_map[0];
            map_n += 1;
        }
        if let (true, Some(page)) = (wants.machine, req.delegated.machine_page) {
            map_buf[map_n] = (
                machine_statistics_contract::PAGE_VIRTUAL_ADDRESS,
                page,
                moho_abi::address_space::MAP_READ_ONLY,
            );
            map_n += 1;
        }
        (map_buf, map_n)
    }

    /// **The resolver badges job `label` is placed**, and whether one it should hold could not be
    /// granted (milestone 892): the table's one zone for a program in it, or an installed image's
    /// granted zones, each asked for by its note (`granted_zones`), at most one per resolver slot.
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
        let (Some(digest), Some(program)) = (job.image_digest, program) else {
            return (out, false);
        };
        let Ok(Some(note)) = program.note(
            capability_manifest_note::OWNER,
            capability_manifest_note::MANIFEST,
        ) else {
            return (out, false);
        };
        let Ok(asked) = capability_manifest_note::zones(note) else {
            return (out, false);
        };
        let (fs, budgets) = (self.c.fs, (self.c.own_ut, self.c.table_generations));
        let (spawn, fs_mapped) = (&mut self.spawn, &mut self.fs_mapped);
        let (mut n, mut failed) = (0, false);
        granted_zones((fs, budgets, fs_mapped), &digest, asked, |zone| {
            if failed || n == out.len() {
                return;
            }
            let (copy, f) = spawn.resolver_for(label, Some(zone));
            out[n] = copy;
            n += 1;
            failed |= f;
        });
        (out, failed)
    }

    /// Lay out a `std` child's endowment in `region` from the same decisions the native one reads.
    fn std_layout(
        &self,
        region: u64,
        out: (u64, u64),
        wants: &Wants,
        dir: &DirWiring,
        (args_page, installer, catalog_page, resolvers, index_sources, stdin, source): StdParts,
    ) -> StdLayout {
        let Channels {
            clock_page,
            config_page,
            entropy,
            network,
            ..
        } = self.c;
        StdLayout::new(
            region,
            out,
            StdGrants {
                dir: dir
                    .narrowed
                    .map(|ep| (ep, dir.channel.map_or(0, |f| f.page))),
                clock: wants.clock.then_some(clock_page),
                config: wants.config.then_some(config_page),
                entropy: entropy.filter(|_| wants.entropy),
                args: args_page,
                network: network.filter(|_| wants.network),
                installer,
                catalog: catalog_page,
                resolvers,
                index_sources,
                stdin,
                source,
            },
        )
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

/// **What the spawn service says when it will not build an isolated child** (milestone 52), on the
/// terminal's sink, ahead of the status its parent waits for. Each names the one thing that went
/// wrong, because the parent's `swish -c` has no other way to know.
const NOT_A_CHILD_REQUEST: &[u8] =
    b"  swish -c: the spawn service refused a request that was not an isolated child's\n";

/// The job pool had no room for a child's region. See [`NOT_A_CHILD_REQUEST`].
const NO_ROOM_FOR_A_SHELL: &[u8] =
    b"  swish -c: the job pool has no room for a child shell; nothing was run\n";

/// The region, the caretaker or the child itself could not be built. See [`NOT_A_CHILD_REQUEST`].
const COULD_NOT_BUILD_THE_CHILD: &[u8] =
    b"  swish -c: the spawn service could not build a child shell\n";

/// **The region an isolated child shell is built in**, in pages (milestone 52): the child's own
/// image's segments, then what a directory-granted native job spends beyond its program
/// ([`DIR_JOB_REGION_PAGES`] less [`JOB_REGION_PAGES`]): its thread control block, its
/// address-space root, the tables for the windows it touches, the mapping records of §13
/// (capability revocation and untyped reclamation) and the caretaker that serves the directory it
/// stands in; and the taller stack a shell keeps its own endowments on.
///
/// Sized from the image in hand rather than from a constant, because the shell is the largest
/// program this boot builds and its size is not a number anyone should have to keep level here.
fn shell_child_region_pages(program: &static_elf::Elf) -> u64 {
    let image: u64 = program
        .segments()
        .map(|segment| {
            let pages = segment.page_range(process_builder::PAGE_BYTES);
            (pages.end - pages.start) / process_builder::PAGE
        })
        .sum();
    image + (DIR_JOB_REGION_PAGES - JOB_REGION_PAGES) + (SHELL_STACK_PAGES - CHILD_STACK_PAGES)
}

/// Receive the capabilities a request delegated, in protocol order (the interrupt pair, sink,
/// source, diagnostics, the screen-narrowed tail's completion endpoint of §106, the `--mem` budget,
/// the machine page), each only if it was promised, so both sides stay in lockstep.
fn receive_delegated(
    spawn: &mut SpawnEndpoint,
    wiring: spawn_protocol::Wiring,
    (mem_pages, prog): (u64, Option<Program>),
) -> Delegated {
    let interruptible = wiring.interruptible;
    let (job_ut, job_fr) = if interruptible {
        (
            opt_capability(spawn.receive_capability().1),
            opt_capability(spawn.receive_capability().1),
        )
    } else {
        (None, None)
    };
    // A held job's region and exit come right after the interrupt pair (milestone 933), and a share
    // view after them for a program that declares one.
    let held = if wiring.held {
        let region = opt_capability(spawn.receive_capability().1);
        let exit = opt_capability(spawn.receive_capability().1);
        match (region, exit) {
            (Some(r), Some(e)) => Some((r, e)),
            (r, e) => {
                // Half a pair is a malformed request: give back what arrived, build nothing.
                for c in [r, e].into_iter().flatten() {
                    capability_delete(c);
                }
                None
            }
        }
    } else {
        None
    };
    let share = if wiring.held && prog.is_some_and(spawn_protocol::held_shares) {
        opt_capability(spawn.receive_capability().1)
    } else {
        None
    };
    let sink = if wiring.sink {
        opt_capability(spawn.receive_capability().1)
    } else {
        None
    };
    let source = if wiring.source {
        opt_capability(spawn.receive_capability().1)
    } else {
        None
    };
    let diagnostics = if wiring.diagnostics {
        opt_capability(spawn.receive_capability().1)
    } else {
        None
    };
    // A held job's `SCREEN_BIT` only picks its output; its exit endpoint is the held one.
    let screen = if wiring.screen && !wiring.held {
        opt_capability(spawn.receive_capability().1)
    } else {
        None
    };
    let budget = if mem_pages > 0 {
        opt_capability(spawn.receive_capability().1)
    } else {
        None
    };
    let machine_page = if wiring.machine {
        opt_capability(spawn.receive_capability().1)
    } else {
        None
    };
    Delegated {
        job_ut,
        job_fr,
        held,
        share,
        sink,
        source,
        diagnostics,
        screen,
        budget,
        machine_page,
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
