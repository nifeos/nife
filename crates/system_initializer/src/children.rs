//! The builders: the thin shapes over the ABI that make one child each (a grant, a caretaker, the
//! network stack, a graphical terminal session, the terminal), and `reclaim`. Why caretakers and
//! sessions are built and reclaimed the way they are is in `nifeos/record:notes/system-initializer/children.md`.
//!
//! Name: provisional (milestone 843's lane, 2026-10-11 UTC).

use driver_process_contract::display;

use super::devices::{DeviceGrant, DirectGrant};
use super::*;

// -------------------------------------------------------------------------------------------
// The thin shapes over the ABI. The loader itself is `supervision_contract`'s.
// -------------------------------------------------------------------------------------------

/// **Build the caretaker a directory grant is delivered by**, and hand back its endpoint.
///
/// `fs_subtree_caretaker` for a directory, or `fs_nameset_caretaker` when `set` names any names
/// (`spawn_protocol::NAMESET_BIT`). Either way the caretaker reads the directory `name` and the set
/// on a grant page written here from the job's `region` (`caretaker_start_conventions::grant::write_page`),
/// and its `START` words carry only the rights: `care_words` that still carry a name are refused
/// before anything is built. A set only narrows the directory it names, so it is taken for any
/// program: a program that hears words is granted the names its words designated, and `rm` the
/// one operand it was given. For a program that hears words, the rights the shell asked for are
/// clamped to what `manifest` allows (§170 (how a foreign program is told what to do) clause 4),
/// which for unvouched bytes is read-only. Out of line so its locals stay off the spawn service's
/// frame.
#[inline(never)]
pub(super) fn build_grant(
    own_ut: u64,
    region: u64,
    fs: Fs,
    care: &Caretakers,
    care_words: (u64, u64, u64),
    (name, set): (&[u8], &[u8]),
    manifest: Option<moho_abi::grant::Manifest>,
) -> Option<u64> {
    use caretaker_start_conventions::grant as gr;
    if !gr::words_carry_no_name(care_words.0, care_words.1, care_words.2) {
        return None;
    }
    let rights = match manifest.map(|m| m.program_argument) {
        Some(moho_abi::grant::ProgramArgumentDeclaration::Words(g)) => {
            gr::specification_rights(care_words.2) & g.rights()
        }
        _ => gr::specification_rights(care_words.2),
    };
    let words = (0, 0, gr::specification(0, rights));
    let caretaker = if caretaker_start_conventions::nameset::count(set) != 0 {
        care.nameset.as_ref()
    } else {
        care.subtree.as_ref()
    }?;
    let page = grant_page(own_ut, region, name, set)?;
    let ep = build_caretaker(own_ut, region, caretaker, fs, words, page);
    capability_delete(page);
    ep
}

/// **Write a caretaker's grant page on a page from the child's `region`**: the directory `name`
/// and the name `set`, `caretaker_start_conventions::grant::write_page`'s layout. `None` when the region
/// cannot pay for the page or the two do not fit, which the shell's own bounds make unexpected.
fn grant_page(own_ut: u64, region: u64, name: &[u8], set: &[u8]) -> Option<u64> {
    let page = retype_page_frame(region).ok()?;
    // Fresh from the child's region, so reaping the child takes this mapping back.
    let Ok(ours) = process_builder::map_scratch(page, true, own_ut) else {
        capability_delete(page);
        return None;
    };
    // SAFETY: `ours` is one page mapped read/write just above, and nothing else reaches it.
    let out = unsafe {
        core::slice::from_raw_parts_mut(ours as *mut u8, spawn_protocol::IMAGE_PAGE as usize)
    };
    let written = caretaker_start_conventions::grant::write_page(name, true, set, out);
    // Written, and the child's from here: give our window onto it up (milestone 95 (an unmap
    // primitive), §249 (a running address space stays nameable)).
    process_builder::give_up_own_page(ours);
    if written.is_none() {
        capability_delete(page);
        return None;
    }
    Some(page)
}

/// **Build a caretaker for one directory grant and hand back its endpoint**, which the program
/// holds instead of anything naming the file server (DECISIONS §92 (a caretaker is supervised by
/// the client it serves)). Everything comes from the client's `region`; `care_words` are the
/// `START` words, carrying the rights alone, and `grant` the page [`build_grant`] wrote, mapped
/// read-only at [`GRANT_PAGE_VA`]. `None` when the descent is refused or the build fails.
/// See `nifeos/record:notes/system-initializer/children.md`.
///
/// # BUGS
///
/// - A caretaker that dies before answering parks the progenitor: no receive has a deadline.
pub(super) fn build_caretaker(
    own_ut: u64,
    region: u64,
    care: &static_elf::Elf,
    fs: Fs,
    care_words: (u64, u64, u64),
    grant: u64,
) -> Option<u64> {
    let narrow_ep =
        retype_into_kernel_object_from(region, moho_abi::object_type::RENDEZVOUS).ok()?;
    let ready = retype_into_kernel_object_from(region, moho_abi::object_type::RENDEZVOUS).ok()?;
    let maps = [
        (
            FS_CLIENT_PAGE_VA,
            fs.page,
            moho_abi::address_space::MAP_READ_WRITE,
        ),
        (GRANT_PAGE_VA, grant, moho_abi::address_space::MAP_READ_ONLY),
    ];
    // Its whole authority: no untyped, no clock, no terminal, nothing that names another process.
    let built = build_child(
        own_ut,
        region,
        care,
        &ChildEndowment {
            capabilities: &[
                (fs.ep, moho_abi::rights::WRITE),
                (narrow_ep, moho_abi::rights::READ),
                (ready, moho_abi::rights::WRITE),
            ],
            maps: &maps,
            stack_pages: CARETAKER_STACK_PAGES,
            ..ChildEndowment::new(Retention::Nothing)
        },
    );
    // No fault slot: the client's reap collects it, and a second death message would make
    // `job_undertaker` trap on a tid the scheduler no longer knows.
    let child = built.ok()?;
    let started = start_child(child, care_words.0, care_words.1, care_words.2);
    if !started {
        capability_delete(ready);
        capability_delete(narrow_ep);
        return None;
    }
    // The one bounded wait: the caretaker answers `READY` or `DESCENT_REFUSED`, never nothing.
    let (verdict, _, _) = receive(ready);
    capability_delete(ready);
    if verdict == caretaker_start_conventions::READY {
        Some(narrow_ep)
    } else {
        // A refused descent; the caretaker has already exited.
        capability_delete(narrow_ep);
        None
    }
}

/// **Give a failed job's region back, retrying while something in it can still run.**
///
/// A destroy of a region holding a live thread is refused with the kill of §16 (object revocation:
/// reclaim the objects a process built) armed, and one preemption later succeeds
/// (`sched::reclaim_region`). The path is reached when a directory grant's caretaker was built and
/// its program was not. Bounded and silent on failure, unlike `job_undertaker`: a trap here would
/// take the prompt down over one command's memory. See `nifeos/record:notes/system-initializer/children.md`.
pub(super) fn reclaim(region: u64) {
    for _ in 0..RECLAIM_ATTEMPTS {
        if process_builder::memory_region_destroy(region) {
            return;
        }
        user_mode_runtime::yield_now();
    }
}

/// How many times [`reclaim`] retries. Small, because the only resident it ever waits on is a
/// caretaker that has already been woken and doomed, and one preemption is enough.
///
/// # BUGS
///
/// - Under load the count may miss the preemption and silently strand a region (the note's
///   "How many times `reclaim` retries", `nifeos/record:notes/system-initializer/children.md`).
const RECLAIM_ATTEMPTS: usize = 64;

/// **Build `net_stack` from the NIC trio**, its report endpoint `report`, a `WRITE` copy of the
/// spawn endpoint badged [`spawn_protocol::LEASE_BADGE`]. Returns the full-rights endpoint its
/// clients `CALL`, which this process keeps. The lease is not waited for: it arrives in the spawn
/// loop whenever DHCP answers (milestone 1180 (the boot takes its DHCP lease when it comes)), and a
/// client's `CALL` before then waits in the stack's queue. The endowment is
/// `kernel::user::virtual_io_service::wire_net_server`'s, slot for slot, with
/// `moho_abi::socket::NO_PORT_GRANT`. The caller deletes the trio and `report`; this deletes
/// everything else it made but the endpoint. Failures trap: one means the boot's arithmetic is
/// wrong.
pub(super) fn build_net_stack(
    ut: u64,
    program: &static_elf::Elf,
    [net, net_interrupt, net_dma]: [u64; 3],
    report: u64,
) -> u64 {
    let mapped = map_page_frame(net_dma, NET_DMA_PEEK_VA, true, ut);
    must_ok(mapped);
    // SAFETY: just mapped read/write, one page; the offset is inside it and outside
    // `virtual_io_net_transport`'s rings and buffers (see
    // `kernel::user::DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET`).
    let direct_memory_access_phys = unsafe {
        core::ptr::read_unaligned(
            (NET_DMA_PEEK_VA as *const u8)
                .add(DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET as usize)
                .cast::<u64>(),
        )
    };
    // Read; the rings are `net_stack`'s from here, so our view of them goes (milestone 95).
    process_builder::give_up_own_page(NET_DMA_PEEK_VA);
    let stack = must(retype_into_kernel_object_from(
        ut,
        moho_abi::object_type::RENDEZVOUS,
    ));
    let budget = must(memory_region_split(ut, NET_STACK_BUDGET_PAGES));
    let child = must(build_child(
        ut,
        ut,
        program,
        &ChildEndowment {
            capabilities: &[
                (report, moho_abi::rights::WRITE),
                (net_interrupt, moho_abi::rights::READ),
                (net, moho_abi::rights::WRITE),
                (budget, moho_abi::rights::SPEND_ONLY),
                (stack, moho_abi::rights::READ),
            ],
            // §255 (each socket is its own capability): the endpoint sockets are minted from, and
            // its own address space, so `CLOSE` can take a socket's page back.
            placed: &[
                (
                    moho_abi::socket::stack_slots::MINTING_ENDPOINT_SLOT,
                    stack,
                    moho_abi::rights::WRITE | moho_abi::rights::GRANT,
                ),
                (
                    moho_abi::socket::stack_slots::OWN_ADDRESS_SPACE_SLOT,
                    supervision_contract::CHILDS_OWN_SPACE,
                    moho_abi::rights::WRITE,
                ),
            ],
            maps: &[(NET_DMA_VA, net_dma, moho_abi::address_space::MAP_READ_WRITE)],
            stack_pages: NET_STACK_STACK_PAGES,
            ..ChildEndowment::new(Retention::Nothing)
        },
    ));
    must_ok(start_child(
        child,
        NET_STACK_ROLE_SERVER,
        direct_memory_access_phys,
        moho_abi::socket::NO_PORT_GRANT,
    ));
    capability_delete(budget);
    stack
}

/// **Measure `domain_name_resolver` and build it, not yet started**, or `None` when the table does
/// not vouch for it. Never inlined, so the measured image stays out of [`boot`](crate::boot)'s
/// frame, which the spawn service runs inside for the life of the boot
/// ([`graphical_terminal_grants`]' reason). `None` too with no stack or no entropy (it asks
/// nothing without unguessable ids). Built now because the untyped it is built from is given away
/// before the prompt; started at the lease, which names the server it asks
/// ([`IdleResolver::start`]).
#[inline(never)]
pub(super) fn build_domain_name_resolver_for_boot(
    (fs, table, ut): (&nifefs::Fs<'static>, &str, u64),
    stack: Option<u64>,
    entropy: Option<u64>,
) -> Option<IdleResolver> {
    let program = measured(fs, table, "domain_name_resolver").elf?;
    Some(build_domain_name_resolver(ut, &program, stack?, entropy?))
}

/// **A `domain_name_resolver` built and waiting for the lease** (milestone 1180): the child and its
/// unbadged endpoint.
///
/// Name: provisional, milestone 1180's lane, 2026-11-28 (UTC).
pub(super) struct IdleResolver {
    child: supervision_contract::Child,
    service: u64,
}

impl IdleResolver {
    /// **Start it asking `name_server`**, the lease's, in `moho_abi::socket::lease`'s encoding, on
    /// port 53 over UDP (TCP when a reply is truncated). Returns its unbadged endpoint, which this
    /// process keeps: each resolving job's badged copy is minted from it, and the grant and the
    /// forget are sent through it. `None` when the lease named no name server, and then the child
    /// and its endpoint are deleted.
    ///
    /// # BUGS
    ///
    /// - A resolver deleted idle leaves its pages spent: the untyped they came from was
    ///   given away before the prompt.
    pub(super) fn start(self, name_server: u64) -> Option<u64> {
        use moho_abi::domain_name_resolution::endowment;
        let Ok(server) =
            moho_abi::socket::lease::Ipv4::decode(name_server).map(|address| address.octets())
        else {
            process_builder::forget_thread_control_block(self.child.tcb);
            capability_delete(self.service);
            return None;
        };
        must_ok(start_child(
            self.child,
            endowment::server(server),
            endowment::port_and_transport(53, endowment::TRANSPORT_UDP),
            0,
        ));
        Some(self.service)
    }
}

/// **The two lines the boot says when its lease comes**: the address `net_stack` reported, so the
/// line is evidence rather than an intention, and the name server the resolver asks, or why there
/// is no resolver. The shell owns the terminal by now and edits its line raw, so the lines go to
/// the console as the kernel's do (`system_log_contract::console`): it writes them on a row of
/// their own and redraws the prompt and whatever was typed beneath them.
pub(super) fn announce_lease(console: u64, lease: u64, name_server: Option<u64>) {
    let mut line = [0u8; 80];
    let head = b"progenitor: network stack up; DHCP leased ";
    line[..head.len()].copy_from_slice(head);
    let mut n = head.len();
    n += render_ipv4(lease as u32, &mut line[n..]);
    line[n] = b'\n';
    kernel_line(console, &line[..n + 1]);
    if let Some(name_server) = name_server {
        let head = b"progenitor: name resolver up; asks ";
        line[..head.len()].copy_from_slice(head);
        let mut n = head.len();
        n += render_ipv4(name_server as u32, &mut line[n..]);
        let tail = b", the lease's name server\n";
        line[n..n + tail.len()].copy_from_slice(tail);
        kernel_line(console, &line[..n + tail.len()]);
    } else {
        kernel_line(
            console,
            b"progenitor: no name resolver (no lease name server, no entropy, or not vouched); \
              programs here resolve no names\n",
        );
    }
    user_mode_runtime::send(
        console,
        system_log_contract::console::OPERATION_FLUSH << 56,
        0,
        0,
    );
}

/// `bytes`, newline included, to the console sixteen at a time, a kernel chunk's shape.
pub(super) fn kernel_line(console: u64, bytes: &[u8]) {
    for chunk in bytes.chunks(16) {
        let mut w = [0u8; 16];
        w[..chunk.len()].copy_from_slice(chunk);
        let (lo, hi) = w.split_at(8);
        user_mode_runtime::send(
            console,
            system_log_contract::console::chunk(chunk.len()),
            u64::from_le_bytes(lo.try_into().unwrap_or_default()),
            u64::from_le_bytes(hi.try_into().unwrap_or_default()),
        );
    }
}

/// **Build `domain_name_resolver` on the booted system's stack**, not yet started. The endowment
/// is the kernel harness's (`name_resolver_tests::start_resolver`), slot for slot. Failures trap,
/// for [`build_net_stack`]'s reason.
fn build_domain_name_resolver(
    ut: u64,
    program: &static_elf::Elf,
    stack: u64,
    entropy: u64,
) -> IdleResolver {
    use moho_abi::domain_name_resolution::endowment;
    let service = must(retype_into_kernel_object_from(
        ut,
        moho_abi::object_type::RENDEZVOUS,
    ));
    let budget = must(memory_region_split(ut, RESOLVER_BUDGET_PAGES));
    let child = must(build_child(
        ut,
        ut,
        program,
        &ChildEndowment {
            placed: &[
                (0, service, moho_abi::rights::READ),
                (1, stack, moho_abi::rights::WRITE),
                // Every right: lending a socket a page retyped from this budget needs `GRANT`.
                (2, budget, moho_abi::rights::ALL),
                (3, entropy, moho_abi::rights::WRITE),
                (
                    endowment::OWN_SPACE_SLOT,
                    supervision_contract::CHILDS_OWN_SPACE,
                    moho_abi::rights::WRITE,
                ),
            ],
            stack_pages: RESOLVER_STACK_PAGES,
            ..ChildEndowment::new(Retention::Nothing)
        },
    ));
    capability_delete(budget);
    IdleResolver { child, service }
}

/// **What a `graphical_terminal` session is made of, measured, and whether this boot can launch
/// one.** `held` means the kernel granted a gpu and the table vouches for `gpu_driver` and
/// `display_terminal`; `keyboard` also needs the keyboard's grant and a vouched `keyboard_driver`.
/// The spawn service keeps what is held for every session it builds, and a grant no session can be
/// built from is deleted here. Never inlined, so the measured images stay out of [`boot`]'s frame.
#[inline(never)]
pub(super) fn graphical_terminal_grants(
    fs: &nifefs::Fs<'static>,
    table: &str,
    g: &Endowed,
    ut: u64,
) -> GraphicalTerminalCapabilities {
    let driver = measured(fs, table, "gpu_driver").elf;
    let terminal = measured(fs, table, "display_terminal").elf;
    let held = g.devices.gpu.is_some() && driver.is_some() && terminal.is_some();
    if let Some((gpu, surface)) = g.devices.gpu
        && !held
    {
        gpu.drop();
        capability_delete(surface);
    }
    let kbd_driver = measured(fs, table, "keyboard_driver").elf;
    let keyboard = held && g.devices.keyboard.is_some() && kbd_driver.is_some();
    if let Some(kbd) = g.devices.keyboard
        && !keyboard
    {
        kbd.drop();
    }
    let gpu = g.devices.gpu.filter(|_| held);
    let keyboard = g.devices.keyboard.filter(|_| keyboard);
    let direct =
        gpu.is_some_and(|(gpu, _)| gpu.is_direct()) || keyboard.is_some_and(DeviceGrant::is_direct);
    GraphicalTerminalCapabilities {
        gpu,
        keyboard,
        own_space: g.own_space,
        live_drivers: direct.then(|| {
            must(retype_into_kernel_object_from(
                ut,
                moho_abi::object_type::RENDEZVOUS,
            ))
        }),
        session_ends: held.then(|| {
            must(retype_into_kernel_object_from(
                ut,
                moho_abi::object_type::RENDEZVOUS,
            ))
        }),
        session: None,
        driver,
        terminal,
        kbd_driver,
    }
}

/// The spawn service's half of [`graphical_terminal_grants`]' verdict: whether this boot has the
/// display devices, the devices themselves, and the measured images a session is built from.
/// No [`gpu`](Self::gpu) means no session can be launched: the caps were deleted at boot, and a
/// `graphical_terminal` request is answered [`spawn_protocol::SPAWN_NO_DISPLAY`].
pub(super) struct GraphicalTerminalCapabilities {
    /// The gpu and its surface run, in the slots the boot information page names, held by the
    /// spawn service for the life of the boot.
    pub(super) gpu: Option<(DeviceGrant, u64)>,
    /// The keyboard, likewise.
    pub(super) keyboard: Option<DeviceGrant>,
    /// This process's own address space, which a direct device is reset through.
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
    own_space: u64,
    /// The supervision endpoint of every driver granted direct, outside any session's region, and
    /// only when one of the two devices is direct. It is surveyed and nothing else: nothing reaps
    /// through it, since a reap would take the whole session's region.
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
    live_drivers: Option<u64>,
    /// The session program's supervision endpoint, outside every session's region, and only on a
    /// boot that can launch a session. Like [`Self::live_drivers`] it is surveyed and nothing else:
    /// nothing receives or reaps on it, so a session that ends stays a corpse until
    /// [`Self::retire_ended_session`] destroys its region.
    ///
    /// Name: provisional, minted 2026-12-10 (UTC) by lane/memory-region-destroy-subtree.
    pub(super) session_ends: Option<u64>,
    /// The region of the session launched last, while this process still holds it: from the
    /// launch until [`Self::retire_ended_session`] has destroyed it.
    ///
    /// Name: provisional, minted 2026-12-10 (UTC) by lane/memory-region-destroy-subtree.
    pub(super) session: Option<u64>,
    driver: Option<static_elf::Elf<'static>>,
    terminal: Option<static_elf::Elf<'static>>,
    kbd_driver: Option<static_elf::Elf<'static>>,
}

impl GraphicalTerminalCapabilities {
    /// Whether a driver of an earlier session is still on a direct device: running, or ended and
    /// not yet reclaimed with its session's region. A launch would reset the device under that
    /// session, so it is refused. A survey that cannot answer counts as one.
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
    pub(super) fn has_live_driver(&self) -> bool {
        self.live_drivers.is_some_and(|supervised| {
            user_mode_runtime::survey(supervised, 0).0 != moho_abi::survey::DONE as i64
        })
    }

    /// **Give an ended session's region back**, the drivers and everything the session split with
    /// it: `true` when no session region is held any more. While the session program can still run,
    /// nothing is touched and the answer is `false`. Once it is a corpse on [`Self::session_ends`],
    /// the region is destroyed with `MemoryRegion::DESTROY_SUBTREE`
    /// (`nifeos/record:design/decisions/0321-reclaiming-a-whole-region-subtree.md`): the first call
    /// arms the kill of every driver still parked in it, and it is retried, yielding between tries,
    /// until they are gone. `false` when the tries run out; the region stays closed, and the next
    /// request tries again.
    ///
    /// Called at every spawn request rather than when the session dies, so the spawn loop waits on
    /// nothing new: an ended session's pages wait in the remainder pool's books until the next
    /// request.
    ///
    /// Name: provisional, minted 2026-12-10 (UTC) by lane/memory-region-destroy-subtree.
    pub(super) fn retire_ended_session(&mut self) -> bool {
        let Some(region) = self.session else {
            return true;
        };
        if self.session_ends.is_some_and(session_can_run) {
            return false;
        }
        if !destroy_session_region(region) {
            return false;
        }
        capability_delete(region);
        self.session = None;
        true
    }

    /// Build `driver` on `device`: its registers, its DMA run and its record mapped and listed on
    /// its startup page, and `capabilities` in its low slots. The device is reset first, so it
    /// is quiet and no earlier driver can reach it; `Err(())` when it could not be.
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
    fn build_direct_driver(
        &self,
        l: &GraphicalTerminalLaunch,
        driver: &static_elf::Elf,
        device: &DirectGrant,
        capabilities: &[(u64, u64)],
    ) -> Result<supervision_contract::Child, ()> {
        if device.reset(self.own_space).is_err() {
            return Err(());
        }
        build_child(
            l.own_ut,
            l.region,
            driver,
            &ChildEndowment {
                capabilities,
                maps: &device.maps(),
                windows: &device.windows(),
                fault: self.live_drivers,
                ..ChildEndowment::new(Retention::Nothing)
            },
        )
        .map_err(|_| ())
    }
}

/// Whether any thread `supervised` supervises can still run, or the survey cannot tell: a session
/// program that has not ended keeps its region.
fn session_can_run(supervised: u64) -> bool {
    let mut cursor = moho_abi::survey::DONE;
    loop {
        let (next, _, state) = user_mode_runtime::survey(supervised, cursor);
        if next < 0 {
            return true;
        }
        if next == moho_abi::survey::DONE as i64 {
            return false;
        }
        if state != moho_abi::survey::DEAD {
            return true;
        }
        cursor = next as u64;
    }
}

/// **Destroy a session's region and everything below it**, retrying while a thread in it can still
/// run: `true` once the region is gone. A refusal arms the kill of every such thread, and a parked
/// driver is gone one preemption later, so [`RECLAIM_ATTEMPTS`] tries are the bound [`reclaim`]'s
/// are. The capability is the caller's to delete.
fn destroy_session_region(region: u64) -> bool {
    for _ in 0..RECLAIM_ATTEMPTS {
        if user_mode_runtime::destroy_memory_region_subtree(region) == 0 {
            return true;
        }
        user_mode_runtime::yield_now();
    }
    false
}

/// The session's line discipline, which is the boot's own pair of programs: the supervisor that
/// builds `line_editor`, and the measured `line_editor` bytes it is handed as a blob. A session's
/// discipline is the boot's discipline, built twice from one measurement.
pub(super) struct SessionDiscipline {
    pub(super) supervisor: static_elf::Elf<'static>,
    pub(super) discipline: &'static [u8],
}

/// Where `keyboard_driver` finds its DMA page. Must match `components/src/keyboard_driver.rs`'s
/// `DMA_VA`, the same kernel-and-spawner convention [`RNG_DMA_VA`] is.
const KBD_DMA_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0090_0000,
    ))
    .start()
    .get();

/// `keyboard_driver.rs`'s own `MODE_DIRECT`: a fixed `CALL` to the terminal endpoint instead of a
/// compositor's ring and doorbell (milestone 177 (wire the graphical terminal stack into the real
/// interactive boot)). [`RNG_MODE_VIRTUAL_IO`]'s reasoning.
const KBD_MODE_DIRECT: u64 = 1;

/// Where a `graphical_terminal` session's program writes its screen text and reads its lines.
/// `components/src/graphical_terminal.rs`'s own constants; the same band the boot's shell writes into, so a
/// reader of the wiring meets one convention per role rather than one per program.
const SCREEN_OUT_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_00a0_0000,
    ))
    .start()
    .get();
const SCREEN_IN_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_00a1_0000,
    ))
    .start()
    .get();

/// **One `graphical_terminal` session's region, in pages**: everything the session is made of, so
/// destroying the region once the session program ends ends the drivers with it. Measured on aarch64 and riscv64 under
/// `script/swish-check`'s graphical launch, not counted; it comes out of the remainder pool for
/// the life of the session. How it was measured is in `nifeos/record:notes/system-initializer/budgets.md`.
/// The session's `terminal_supervisor` takes `line_editor_component::supervisor::BUDGET_PAGES` of
/// it whole, so that term is added rather than folded into the measured 464: a larger line editor
/// instance grows the session with it instead of leaving it short.
///
/// # BUGS
///
/// - On `x86_64` this is unmeasured and ungated: there is no graphical leg.
/// - An ended session's pages stay out of the remainder pool until the next spawn request, of any
///   kind, destroys its region ([`GraphicalTerminalCapabilities::retire_ended_session`]).
/// - A launch right after a session ends can be refused with `SPAWN_DISPLAY_BUSY`, while that
///   session's drivers are being ended.
/// - On a mediated display a second session does not come up: its gpu driver resets the device
///   through the kernel's transport, and QEMU then stops the device with "Virtqueue size
///   exceeded". It appears only on a boot whose display was granted mediated, and
///   milestone 1205 (the `VirtualIo` object kind leaves the kernel) retires the mediated paths.
pub(super) const GRAPHICAL_TERMINAL_SESSION_PAGES: u64 =
    464 + DIRECT_DRIVERS_PAGES + line_editor_component::supervisor::BUDGET_PAGES;
// Written out so a changed operator in the sum is a build error, the reason
// `line_editor_component`'s own sums are.
const _: () = assert!(GRAPHICAL_TERMINAL_SESSION_PAGES == 648);

/// **What the two drivers cost the session more when their devices are granted direct**: the
/// builder maps what each driver would have mapped out of a budget of its own, so the tables and
/// the mapping log come out of the region. For `gpu_driver`, a table for the registers, two for
/// the run, one for the record, at most two above them, and the log of the 684-page run; the same
/// for `keyboard_driver` without the log and with one table for its page.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
const DIRECT_DRIVERS_PAGES: u64 = 24;

/// Drop every capability named, freeing the slots: a builder's means, spent once the children hold
/// their own copies or the build failed, so a failed spawn costs no slot for the rest of the boot.
pub(super) fn drop_capabilities(capabilities: &[u64]) {
    for c in capabilities {
        capability_delete(*c);
    }
}

/// The resources one `graphical_terminal` launch is built from and with, as a record because
/// [`build_graphical_terminal_session`] and its builders all take them.
pub(super) struct GraphicalTerminalLaunch<'a> {
    /// The spawn service's own untyped: the loader's scratch tables for every build come from
    /// here, everything the children are made of from [`Self::region`].
    pub(super) own_ut: u64,
    /// The session's region, split from the remainder pool by the caller.
    /// [`build_graphical_terminal_session`] hands it back when the session came up, and destroys it
    /// when it did not.
    pub(super) region: u64,
    /// The session program's fault slot, [`GraphicalTerminalCapabilities`]' own surveyed endpoint
    /// and never `deaths`: no reap collects a session, its region is destroyed whole.
    ///
    /// Name: provisional, minted 2026-12-10 (UTC) by lane/memory-region-destroy-subtree.
    pub(super) session_ends: u64,
    /// The boot discipline's endpoint: the UART arm's keystroke source, the spawn service's only
    /// copy.
    pub(super) boot_terminal: u64,
    /// The shell's result endpoint, the session program's slot 0.
    pub(super) result_ep: u64,
    /// The gpu and its surface run, the spawn service's own: lent, never consumed.
    pub(super) gpu: (DeviceGrant, u64),
    /// The keyboard, when this boot has one; lent likewise.
    pub(super) kbd: Option<DeviceGrant>,
    /// The `graphical_terminal` program itself, measured.
    pub(super) program: &'a static_elf::Elf<'a>,
}

/// **Build a whole `graphical_terminal` session and start it**: `gpu_driver` and
/// `display_terminal` on the gpu's grant (lent, never deleted), then the session's own line
/// discipline with `keyboard_driver` when `kbd` is `Some`, or a raw view of the boot line
/// discipline when it is not. Everything comes from the session's `region` but the loader's
/// tables, and only the session program is supervised, on `session_ends`. A session that came up
/// gives its region back to the caller, who destroys it whole once the session program has ended
/// ([`GraphicalTerminalCapabilities::retire_ended_session`]), which ends the drivers too.
/// `Err(())` is a refused spawn, never a trap, and the region is destroyed and our capability to
/// it deleted. See `nifeos/record:notes/system-initializer/children.md`.
#[inline(never)]
pub(super) fn build_graphical_terminal_session(
    l: &GraphicalTerminalLaunch,
    s: &GraphicalTerminalCapabilities,
    d: &SessionDiscipline,
) -> Result<u64, ()> {
    if graphical_terminal_session_children(l, s, d).is_ok() {
        return Ok(l.region);
    }
    // Bounded and silent, as `reclaim` is: a region the tries could not take stays closed.
    destroy_session_region(l.region);
    capability_delete(l.region);
    Err(())
}

/// [`build_graphical_terminal_session`]'s build, separated from it so the region's disposal is written once
/// rather than at every failure site. Never inlined, for the wrapper's own reason.
#[inline(never)]
fn graphical_terminal_session_children(
    l: &GraphicalTerminalLaunch,
    s: &GraphicalTerminalCapabilities,
    d: &SessionDiscipline,
) -> Result<(), ()> {
    let GraphicalTerminalLaunch {
        boot_terminal, kbd, ..
    } = *l;
    let (Some(gpu_program), Some(disp_program)) = (&s.driver, &s.terminal) else {
        return Err(());
    };
    // Before anything is retyped: a keyboard with no driver refuses the session.
    if kbd.is_some() && s.kbd_driver.is_none() {
        return Err(());
    }
    let (display, driver_report) = start_gpu_driver(l, s, gpu_program)?;

    let (term, out) = start_display_terminal(l, disp_program, display, driver_report)?;

    let arm = match kbd {
        Some(k) => start_keyboard_arm(l, s, d, k, (term, out))?,
        // Only the raw half: a copy badged `proto::Badge::RAW_ONLY`, so the session cannot send a
        // line the boot shell would run with its own authority.
        None => {
            let raw = user_mode_runtime::badge(boot_terminal, u64::from(proto::Badge::RAW_ONLY));
            let Ok(raw) = u64::try_from(raw) else {
                drop_capabilities(&[term, out]);
                return Err(());
            };
            (1, raw, out, None, term)
        }
    };
    start_session_program(l, arm, (term, out))
}

/// A session's keystroke arm, as the session program is wired from it: `(arm, keys_ep, out_page,
/// in_page, write_ep)`, where `arm` is the program's `x0` and `in_page` exists only on arm 0.
type SessionArm = (u64, u64, u64, Option<u64>, u64);

/// Build and start `gpu_driver` from the session's region, which it also maps its frames through,
/// spend-only: its pages come back when the session's region is destroyed whole
/// (`nifeos/record:design/decisions/0321-reclaiming-a-whole-region-subtree.md`). It runs on
/// `components/src/gpu_driver.rs`'s slots 0 to 5, and its `UP` is waited for. On success the display endpoint and the driver's report
/// endpoint, which the terminal phase needs next. On a direct grant, slots 2, 4 and 5 hold the
/// report again, since the driver uses none of them.
///
/// # BUGS
///
/// - The wait for `UP` has no time limit. A driver that traps before it, mediated or direct, leaves
///   the spawn service blocked here and not only the session: a direct driver's fault goes to the
///   session's `live_drivers` endpoint, which nothing receives on while the build runs.
fn start_gpu_driver(
    l: &GraphicalTerminalLaunch,
    s: &GraphicalTerminalCapabilities,
    gpu_program: &static_elf::Elf,
) -> Result<(u64, u64), ()> {
    let GraphicalTerminalLaunch {
        own_ut,
        region,
        gpu,
        ..
    } = *l;
    let Some(display) =
        retype_into_kernel_object_from(region, moho_abi::object_type::RENDEZVOUS).ok()
    else {
        return Err(());
    };
    let Some(driver_report) =
        retype_into_kernel_object_from(region, moho_abi::object_type::RENDEZVOUS).ok()
    else {
        drop_capabilities(&[display]);
        return Err(());
    };
    let built = match &gpu.0 {
        DeviceGrant::Mediated([transport, interrupt, run]) => build_child(
            own_ut,
            region,
            gpu_program,
            &ChildEndowment {
                capabilities: &[
                    (driver_report, moho_abi::rights::WRITE),
                    (*interrupt, moho_abi::rights::READ),
                    (*transport, moho_abi::rights::WRITE),
                    (display, moho_abi::rights::READ),
                    (region, moho_abi::rights::SPEND_ONLY),
                    (*run, moho_abi::rights::READ | moho_abi::rights::WRITE),
                ],
                ..ChildEndowment::new(Retention::Nothing)
            },
        )
        .map_err(|_| ()),
        DeviceGrant::Direct(device) => s.build_direct_driver(
            l,
            gpu_program,
            device,
            &[
                (driver_report, moho_abi::rights::WRITE),
                (device.interrupt, moho_abi::rights::READ),
                (driver_report, moho_abi::rights::WRITE),
                (display, moho_abi::rights::READ),
                // The builder mapped everything, so the budget slot holds a stand-in too: no
                // authority over the session's region that the driver would never use.
                (driver_report, moho_abi::rights::WRITE),
                (driver_report, moho_abi::rights::WRITE),
            ],
        ),
    };
    let Ok(driver) = built else {
        drop_capabilities(&[display, driver_report]);
        return Err(());
    };
    // Role 0, the honest driver. No physical address: the run's first page carries it
    // (`moho_abi::virtual_io::DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET`), and this
    // process could not supply one anyway. A direct grant's record carries both.
    if !start_child(driver, 0, 0, 0) {
        drop_capabilities(&[display, driver_report]);
        return Err(());
    }
    let (up, _, _) = receive(driver_report);
    if up != display::status::UP {
        drop_capabilities(&[display, driver_report]);
        return Err(());
    }
    Ok((display, driver_report))
}

/// Build and start `display_terminal` on `components/src/display_terminal.rs`'s slots 0 to 5,
/// then wait for its `TERM_UP` and the driver's `FLUSHED`. Consumes the display and report
/// endpoints; on success the terminal's endpoint and write page.
fn start_display_terminal(
    l: &GraphicalTerminalLaunch,
    disp_program: &static_elf::Elf,
    display: u64,
    driver_report: u64,
) -> Result<(u64, u64), ()> {
    let GraphicalTerminalLaunch {
        own_ut,
        region,
        gpu,
        ..
    } = *l;
    let Some(term_report) =
        retype_into_kernel_object_from(region, moho_abi::object_type::RENDEZVOUS).ok()
    else {
        drop_capabilities(&[display, driver_report]);
        return Err(());
    };
    let Some(term) = retype_into_kernel_object_from(region, moho_abi::object_type::RENDEZVOUS).ok()
    else {
        drop_capabilities(&[display, driver_report, term_report]);
        return Err(());
    };
    let Some(out) = retype_page_frame(region).ok() else {
        drop_capabilities(&[display, driver_report, term_report, term]);
        return Err(());
    };
    let Some(terminal) = build_child(
        own_ut,
        region,
        disp_program,
        &ChildEndowment {
            capabilities: &[
                (term_report, moho_abi::rights::WRITE),
                (display, moho_abi::rights::WRITE),
                (term, moho_abi::rights::READ),
                (region, moho_abi::rights::SPEND_ONLY),
                (gpu.1, moho_abi::rights::READ | moho_abi::rights::WRITE),
                (out, moho_abi::rights::READ | moho_abi::rights::WRITE),
            ],
            ..ChildEndowment::new(Retention::Nothing)
        },
    )
    .ok() else {
        drop_capabilities(&[display, driver_report, term_report, term, out]);
        return Err(());
    };
    capability_delete(display);
    if !start_child(terminal, video_terminal::status::MODE_DISPLAY, 0, 0) {
        drop_capabilities(&[driver_report, term_report, term, out]);
        return Err(());
    }
    let (tag, _, _) = receive(term_report);
    if tag != video_terminal::status::TERM_UP {
        drop_capabilities(&[driver_report, term_report, term, out]);
        return Err(());
    }
    capability_delete(term_report);
    let (tag, _, _) = receive(driver_report);
    if tag != display::status::FLUSHED {
        drop_capabilities(&[driver_report, term, out]);
        return Err(());
    }
    capability_delete(driver_report);
    Ok((term, out))
}

/// Arm 0: build the session's own line discipline (`line_editor` in `MODE_DISPLAY`) and start
/// `keyboard_driver` behind it in its `MODE_DIRECT`, waiting for its `KEYBOARD_UP`. On failure `term`
/// and `out` are dropped with everything made here.
fn start_keyboard_arm(
    l: &GraphicalTerminalLaunch,
    s: &GraphicalTerminalCapabilities,
    d: &SessionDiscipline,
    k: DeviceGrant,
    (term, out): (u64, u64),
) -> Result<SessionArm, ()> {
    let GraphicalTerminalLaunch { own_ut, region, .. } = *l;
    let Some(session_term) =
        retype_into_kernel_object_from(region, moho_abi::object_type::RENDEZVOUS).ok()
    else {
        drop_capabilities(&[term, out]);
        return Err(());
    };
    let Some(session_out) = retype_page_frame(region).ok() else {
        drop_capabilities(&[term, out, session_term]);
        return Err(());
    };
    let Some(session_in) = retype_page_frame(region).ok() else {
        drop_capabilities(&[term, out, session_term, session_out]);
        return Err(());
    };
    build_terminal(
        own_ut,
        region,
        &d.supervisor,
        d.discipline,
        LINE_EDITOR_MODE_DISPLAY,
        &[
            (
                session_term,
                moho_abi::rights::READ | moho_abi::rights::WRITE | moho_abi::rights::GRANT,
            ),
            (term, moho_abi::rights::WRITE | moho_abi::rights::GRANT),
            (out, moho_abi::rights::READ | moho_abi::rights::WRITE),
            (session_out, moho_abi::rights::READ),
            (session_in, moho_abi::rights::READ | moho_abi::rights::WRITE),
        ],
    );
    let Some(report) =
        retype_into_kernel_object_from(region, moho_abi::object_type::RENDEZVOUS).ok()
    else {
        drop_capabilities(&[term, out, session_term, session_out, session_in]);
        return Err(());
    };
    // The guard in `graphical_terminal_session_children` saw this `Some`.
    let kbd_program = s.kbd_driver.as_ref().unwrap();
    let (built, mode) = match &k {
        DeviceGrant::Mediated([transport, interrupt, run]) => (
            build_child(
                own_ut,
                region,
                kbd_program,
                &ChildEndowment {
                    capabilities: &[
                        (report, moho_abi::rights::WRITE),
                        (*interrupt, moho_abi::rights::READ),
                        (*transport, moho_abi::rights::WRITE),
                        (session_term, moho_abi::rights::WRITE),
                    ],
                    maps: &[(KBD_DMA_VA, *run, moho_abi::address_space::MAP_READ_WRITE)],
                    ..ChildEndowment::new(Retention::Nothing)
                },
            )
            .map_err(|_| ()),
            KBD_MODE_DIRECT,
        ),
        // The mode is the role in the record, and slot 2 holds the report again.
        DeviceGrant::Direct(device) => (
            s.build_direct_driver(
                l,
                kbd_program,
                device,
                &[
                    (report, moho_abi::rights::WRITE),
                    (device.interrupt, moho_abi::rights::READ),
                    (report, moho_abi::rights::WRITE),
                    (session_term, moho_abi::rights::WRITE),
                ],
            ),
            0,
        ),
    };
    let Ok(driver) = built else {
        drop_capabilities(&[term, out, session_term, session_out, session_in, report]);
        return Err(());
    };
    if !start_child(driver, mode, 0, 0) {
        drop_capabilities(&[term, out, session_term, session_out, session_in, report]);
        return Err(());
    }
    let (tag, _, _) = receive(report);
    if tag != video_terminal::status::KEYBOARD_UP {
        drop_capabilities(&[term, out, session_term, session_out, session_in, report]);
        return Err(());
    }
    capability_delete(report);
    Ok((0, session_term, session_out, Some(session_in), session_term))
}

/// Build and start the `graphical_terminal` program on its arm's wiring, then drop the wiring's
/// means, whether or not the build worked.
fn start_session_program(
    l: &GraphicalTerminalLaunch,
    (arm, keys_ep, out_page, in_page, write_ep): SessionArm,
    (term, out): (u64, u64),
) -> Result<(), ()> {
    let GraphicalTerminalLaunch {
        own_ut,
        region,
        session_ends,
        result_ep,
        program: screen_elf,
        ..
    } = *l;
    // `components/src/graphical_terminal.rs`'s slots 0 to 2; the line page only on arm 0.
    let mut maps = [
        (
            SCREEN_OUT_VA,
            out_page,
            moho_abi::address_space::MAP_READ_WRITE,
        ),
        (0, 0, 0),
    ];
    let n_maps = match in_page {
        Some(p) => {
            maps[1] = (SCREEN_IN_VA, p, moho_abi::address_space::MAP_READ_ONLY);
            2
        }
        None => 1,
    };
    let Some(session) = build_child(
        own_ut,
        region,
        screen_elf,
        &ChildEndowment {
            capabilities: &[
                (result_ep, moho_abi::rights::WRITE),
                (write_ep, moho_abi::rights::WRITE),
                (keys_ep, moho_abi::rights::WRITE),
            ],
            maps: &maps[..n_maps],
            fault: Some(session_ends),
            ..ChildEndowment::new(Retention::Nothing)
        },
    )
    .ok() else {
        drop_capabilities(&[term, out, keys_ep]);
        if let Some(p) = in_page {
            drop_capabilities(&[out_page, p]);
        }
        return Err(());
    };
    // Never `boot_terminal`: it is our only copy, kept for the next session.
    drop_capabilities(&[term, out, keys_ep]);
    if let Some(p) = in_page {
        drop_capabilities(&[out_page, p]);
    }
    if !start_child(session, arm, 0, 0) {
        return Err(());
    }
    Ok(())
}

/// Write `addr` (big-endian octets in the low 32 bits) as dotted decimal at the front of `out`;
/// the length. `out` must hold fifteen bytes.
pub(super) fn render_ipv4(addr: u32, out: &mut [u8]) -> usize {
    let mut n = 0;
    for (i, octet) in addr.to_be_bytes().into_iter().enumerate() {
        if i > 0 {
            out[n] = b'.';
            n += 1;
        }
        let mut started = false;
        for div in [100u8, 10, 1] {
            let d = octet / div % 10;
            if d != 0 || started || div == 1 {
                out[n] = b'0' + d;
                n += 1;
                started = true;
            }
        }
    }
    n
}

/// **Build the terminal: `terminal_supervisor`, which builds `line_editor` from `td_bytes`.**
/// `capabilities` is in `line_editor_component::supervisor`'s slot order after its budget (the terminal
/// endpoint with every right, the output sink, the three pages, and the console's reply endpoint in
/// console mode), and is copied, not moved. `ut` is where the loader's tables come from and
/// `budget` is the region the supervisor is made of: the same root at boot, `own_ut` and the job
/// region in a session. No swap endpoint is passed, because nothing yet asks the supervisor to swap
/// (§308 (the installer asks the terminal to swap) is ruled, milestone 694 (the installer asks the
/// terminal to swap) builds it), so it gets `BUDGET_PAGES` and no copy of its own image.
pub(super) fn build_terminal(
    ut: u64,
    budget: u64,
    ts_elf: &static_elf::Elf,
    td_bytes: &[u8],
    mode: u64,
    capabilities: &[(u64, u64)],
) {
    use line_editor_component::supervisor as s;
    let budget_pages = must(memory_region_split(budget, s::BUDGET_PAGES));
    let mut all = [(0u64, 0u64); 8];
    all[0] = (budget_pages, moho_abi::rights::ALL);
    all[1..=capabilities.len()].copy_from_slice(capabilities);
    let sup = must(build_child(
        ut,
        budget,
        ts_elf,
        &ChildEndowment {
            capabilities: &all[..=capabilities.len()],
            blobs: &[(s::ELF_VA, td_bytes)],
            stack_pages: CHILD_STACK_PAGES,
            ..ChildEndowment::new(Retention::Nothing)
        },
    ));
    let Some(lengths) = s::image_lengths(td_bytes.len() as u64, 0, 0) else {
        fail()
    };
    must_ok(start_child(sup, mode, lengths, 0));
    capability_delete(budget_pages);
}

pub(super) fn memory_region_split(ut: u64, pages: u64) -> Result<u64, ()> {
    process_builder::memory_region_split(ut, pages).map_err(|_| ())
}

/// Pages `root_supervisor`'s own instance is built in besides the images of the programs it
/// supervises: its segments, stack and tables, the plan page, and `spawner`'s and
/// `sub_server_supervisor`'s images.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
const SUPERVISION_TREE_INSTANCE_PAGES: u64 = 256;

/// Pages of `root_supervisor`'s construction budget besides what each supervised program costs:
/// `sub_server_supervisor` and the endpoints between them.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
const SUPERVISION_TREE_BUDGET_PAGES: u64 = 256;

/// Pages one spawner's instance takes beyond its segments and the image it is handed: its stack,
/// its tables, the plan page and its thread.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
const SUB_SERVER_OVERHEAD_PAGES: u64 = 64;

/// The pages `bytes` spans.
pub(super) fn image_pages(bytes: &[u8]) -> u64 {
    (bytes.len() as u64).div_ceil(process_builder::PAGE)
}

/// The pages an image's segments span once loaded, `bss` included; `None` for bytes that do not
/// parse.
pub(super) fn segment_pages(bytes: &[u8]) -> Option<u64> {
    let elf = static_elf::Elf::parse(bytes).ok()?;
    Some(
        elf.segments()
            .map(|s| {
                let pages = s.page_range(process_builder::PAGE_BYTES);
                (pages.end - pages.start) / process_builder::PAGE
            })
            .sum(),
    )
}

/// An image's bytes, when the measurement table vouches for them.
pub(super) fn vouched_image<'a>(
    (fs, table): (&nifefs::Fs<'a>, &str),
    name: &str,
) -> Option<&'a [u8]> {
    let bytes = fs.read(name)?;
    measured_boot::verify_in_manifest(table, name, bytes)
        .is_ok()
        .then_some(bytes)
}

/// **Start the supervision tree** (milestone 811 (the boot services leave the kernel), fork 4):
/// `root_supervisor` from measured bytes, handed the measured bytes of `spawner` and
/// `sub_server_supervisor`, a budget sized for `supervised`, and a copy of the spawn endpoint
/// badged [`spawn_protocol::SUPERVISION_BADGE`] to report on (`process_builder::supervision_tree`).
/// `false`, having built nothing and recorded it in `refusals`, on a boot whose table does not
/// vouch for all three; a build that fails traps, as every boot build does.
///
/// The tree holds each program's passed capabilities from here on, so the caller deletes its own
/// copies once this returns (fork 5).
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
#[inline(never)]
pub(super) fn start_supervision_tree(
    memory: u64,
    (fs, table): (&nifefs::Fs<'static>, &str),
    spawn_endpoint: u64,
    refusals: &mut Refusals,
    supervised: &[process_builder::supervision_tree::Program],
) -> bool {
    let (Some(root), Some(spawn_server), Some(sub_server_supervisor)) = (
        measured(fs, table, "root_supervisor").elf,
        vouched_image((fs, table), "spawner"),
        vouched_image((fs, table), "sub_server_supervisor"),
    ) else {
        refusals.tree = Some(
            b"progenitor: no supervision tree (root_supervisor, spawner or sub_server_supervisor not vouched)\n",
        );
        return false;
    };
    // Each program is copied into the root's instance, and again into its spawner's, which the
    // root builds from its budget beside the program's own.
    let sub_server_pages = must(segment_pages(spawn_server).ok_or(()));
    let images: u64 = supervised.iter().map(|p| image_pages(p.image)).sum();
    let budgets: u64 = supervised
        .iter()
        .map(|p| {
            // A spawner that resets its program's device maps it in its own space, whose tables
            // come out of the root's region.
            let reset = match p.reset {
                Some(_) => process_builder::device_reset::TABLE_PAGES,
                None => 0,
            };
            p.budget_pages
                + sub_server_pages
                + image_pages(p.image)
                + SUB_SERVER_OVERHEAD_PAGES
                + reset
        })
        .sum();
    let tree = process_builder::supervision_tree::Tree {
        root: &root,
        spawn_server,
        sub_server_supervisor,
        supervised,
    };
    let report = must(badged(spawn_endpoint, spawn_protocol::SUPERVISION_BADGE));
    let instance = must(memory_region_split(
        memory,
        SUPERVISION_TREE_INSTANCE_PAGES + images,
    ));
    let budget = must(memory_region_split(
        memory,
        SUPERVISION_TREE_BUDGET_PAGES + budgets,
    ));
    let root = must(process_builder::supervision_tree::build_supervision_tree(
        memory, instance, &tree, budget, report, None,
    ));
    must_ok(start_child(root, 0, 0, 0));
    capability_delete(budget);
    capability_delete(report);
    true
}

/// **What the spawn loop says for one report from the supervision tree**
/// ([`spawn_protocol::SUPERVISION_BADGE`]), in `supervision_contract`'s report protocol: `kind`,
/// then the kind's first word. One line on the console, as kernel lines go; a kind this boot does
/// not know is said by number.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
pub(super) fn announce_tree_report(console: u64, kind: u64, w1: u64) {
    use supervision_contract::{
        REPORT_CONSTRUCTION_AUTHORITY_DROPPED, REPORT_FAILED, REPORT_SERVER_RAN,
        REPORT_SUP_GAVE_UP, REPORT_SUP_SAW_DEATH,
    };
    let (head, number): (&[u8], Option<u64>) = match (kind, w1) {
        (REPORT_CONSTRUCTION_AUTHORITY_DROPPED, 1) => (
            b"supervision: root_supervisor dropped its construction budget; retype answers NoSuchSlot",
            None,
        ),
        (REPORT_CONSTRUCTION_AUTHORITY_DROPPED, _) => (
            b"supervision: root_supervisor did NOT drop its construction budget; it can still build",
            None,
        ),
        (caretaker_start_conventions::READY, _) => (b"supervision: a supervised program is ready", None),
        (driver_process_contract::clock::READY, _) => {
            (b"supervision: the clock service is ready", None)
        }
        (REPORT_SERVER_RAN, attempt) => (b"supervision: a supervised program ran, attempt ", Some(attempt)),
        (REPORT_SUP_SAW_DEATH, label) => (b"supervision: a death in the tree, label ", Some(label)),
        (REPORT_SUP_GAVE_UP, restarts) => (b"supervision: gave up after restarts: ", Some(restarts)),
        (REPORT_FAILED, stage) => (b"supervision: the tree could not be built, stage ", Some(stage)),
        (other, _) => (b"supervision: report of unknown kind ", Some(other)),
    };
    let mut line = [0u8; 112];
    line[..head.len()].copy_from_slice(head);
    let mut n = head.len();
    if let Some(number) = number {
        n += render_decimal(number, &mut line[n..]);
    }
    line[n] = b'\n';
    kernel_line(console, &line[..n + 1]);
    user_mode_runtime::send(
        console,
        system_log_contract::console::OPERATION_FLUSH << 56,
        0,
        0,
    );
}

/// `value` in decimal at the front of `out`, which holds twenty digits; the length written.
pub(super) fn render_decimal(mut value: u64, out: &mut [u8]) -> usize {
    let mut digits = [0u8; 20];
    let mut n = 0;
    loop {
        digits[n] = b'0' + (value % 10) as u8;
        n += 1;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    for (i, d) in digits[..n].iter().rev().enumerate() {
        out[i] = *d;
    }
    n
}
