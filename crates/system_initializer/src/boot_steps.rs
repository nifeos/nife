//! The steps [`boot`] builds the interactive system in: reading and measuring the archive, the
//! kernel-granted device services, the terminal stack, the shell, the login stack and the budget
//! giveaway, with the password helpers the login stack calls. Each step is never inlined, so its
//! temporaries stay out of `boot`'s frame, which is live for the whole boot because the spawn
//! service runs inside it. The order of the steps is the capability table's budget; see
//! `nifeos/record:notes/system-initializer/the-boot-order.md`.
//!
//! Name: provisional (long-function paydown lane, 2026-10-12 UTC).

use super::*;

/// Draw `out.len()` bytes from the entropy service through `request`, at most
/// [`moho_abi::entropy::MAXIMUM_BYTES`] at a time, as `components/src/credentialer.rs`'s `fill`
/// does. `false` when the service could not supply them all; the caller then generates no password.
fn fill_entropy(request: u64, out: &mut [u8]) -> bool {
    let mut done = 0;
    while done < out.len() {
        let want = (out.len() - done).min(moho_abi::entropy::MAXIMUM_BYTES);
        let (r0, r1) = call(
            request,
            moho_abi::entropy::request(moho_abi::entropy::Operation::GET, want)
                .expect("GET is a defined operation"),
            0,
        );
        let Some(n) = moho_abi::entropy::delivered_length_bytes(r0) else {
            return false;
        };
        if n < want {
            return false;
        }
        done += moho_abi::entropy::copy_delivered_bytes(n, r1, &mut out[done..]);
    }
    true
}

/// Hex-encode `bytes` into `out` (`out.len() == 2 * bytes.len()`), lowercase, so a generated
/// password is printable and typeable.
fn hex_password(bytes: &[u8], out: &mut [u8]) {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    for (i, &b) in bytes.iter().enumerate() {
        out[i * 2] = DIGITS[(b >> 4) as usize];
        out[i * 2 + 1] = DIGITS[(b & 0xf) as usize];
    }
}

/// A child's capability grants and page mappings, the two slices a `ChildEndowment` takes as `capabilities`
/// and `maps`, so the `x86_64` split of the input endowment is one `let` per branch. `'a` ties the
/// slices to the `let`'s block.
type EndowmentSlices<'a> = (&'a [(u64, u64)], &'a [(u64, u64, u64)]);

/// The programs and blobs [`boot`] reads out of the archive in its one measured pass.
pub(super) struct BootPrograms {
    pub(super) catalog: &'static str,
    /// The image's index sources, measured (milestone 801); empty as the catalog is.
    pub(super) index_sources: &'static str,
    pub(super) con_elf: measured_boot::Verdict<'static>,
    pub(super) log_elf: Option<static_elf::Elf<'static>>,
    pub(super) in_elf: measured_boot::Verdict<'static>,
    pub(super) td_elf: measured_boot::Verdict<'static>,
    pub(super) ts_elf: measured_boot::Verdict<'static>,
    pub(super) sh_elf: measured_boot::Verdict<'static>,
    pub(super) sink_elf: Option<static_elf::Elf<'static>>,
    pub(super) ent_elf: Option<static_elf::Elf<'static>>,
    pub(super) net_elf: Option<static_elf::Elf<'static>>,
    pub(super) login: LoginPrograms,
    pub(super) reaper_elf: measured_boot::Verdict<'static>,
    pub(super) care_elf: Option<static_elf::Elf<'static>>,
    pub(super) set_elf: Option<static_elf::Elf<'static>>,
    pub(super) fs_scoped: bool,
}

/// What the login stack is built from: its four programs and the three blobs `login` is handed.
pub(super) struct LoginPrograms {
    cred_elf: Option<static_elf::Elf<'static>>,
    idp_elf: Option<static_elf::Elf<'static>>,
    login_elf: Option<static_elf::Elf<'static>>,
    audit_elf: Option<static_elf::Elf<'static>>,
    care_blob: &'static [u8],
    keeper_blob: &'static [u8],
    timetable_blob: &'static [u8],
}

/// The programs the shell can spawn, and the names the measurement refused among them.
pub(super) struct Spawnable {
    pub(super) progs: [Option<static_elf::Elf<'static>>; program_table::PROGRAM_COUNT],
    /// Which programs this initial ramdisk has no entry for, so a spawn of one is answered
    /// [`program_table::spawn_protocol::SPAWN_NOT_IN_IMAGE`] rather than as a build failure.
    pub(super) absent: [bool; program_table::PROGRAM_COUNT],
    pub(super) refused: [&'static str; program_table::PROGRAM_COUNT],
    pub(super) refused_n: usize,
}

/// What the entropy step decided, carried to the announcement and the spawn service.
pub(super) struct Entropy {
    pub(super) ready: bool,
    pub(super) from_instruction: bool,
    pub(super) client: Option<u64>,
}

/// The kernel-granted devices' outcome: the graphical terminal verdict (`screen`, as [`Channels`]
/// names it), whether the firmware's screen has a terminal, entropy, and the network.
pub(super) struct DeviceServices {
    pub(super) screen: GraphicalTerminalCapabilities,
    pub(super) has_screen: bool,
    pub(super) entropy: Entropy,
    /// The stack's full-rights client endpoint.
    pub(super) network: Option<u64>,
    /// The spawn endpoint, when the network needed it early: the stack's lease report is a badged
    /// copy of it (milestone 1180 (the boot takes its DHCP lease when it comes)).
    pub(super) spawn_endpoint: Option<u64>,
    /// The name resolver, built and waiting for the lease to name its server (milestones 892
    /// and 1180).
    pub(super) resolver: Option<IdleResolver>,
}

/// The terminal contract's endpoint and the shell's two pages, which the progenitor retypes.
#[derive(Clone, Copy)]
pub(super) struct Terminal {
    pub(super) ep: u64,
    pub(super) out: u64,
    pub(super) input: u64,
    /// The console's request endpoint, badged as this process's: the lease's lines (milestone 1180) and the supervision
    /// tree's reports (milestone 811 (the boot services leave the kernel)) go to it as kernel lines do, so they land on a row of their
    /// own above the prompt.
    pub(super) console: u64,
}

/// The spawn channel and the supervision endpoint every job is born holding.
#[derive(Clone, Copy)]
pub(super) struct SpawnChannel {
    pub(super) spawn_ep: u64,
    pub(super) result_ep: u64,
    pub(super) deaths: u64,
}

/// What the steps after the terminal share: the endowment, the construction budget, the terminal,
/// and whether this boot has a filesystem.
pub(super) struct Wiring<'g> {
    pub(super) g: &'g Endowed,
    pub(super) ut: u64,
    pub(super) term: Terminal,
    pub(super) with_fs: bool,
    /// What came on the spawn endpoint while the progenitor waited for the file service, for the
    /// spawn loop ([`Channels::early`]).
    pub(super) early: [Option<(u64, u64, u64, u64)>; EARLY_MAXIMUM],
    /// The kernel's version pair, from start word 3, for the spawn loop
    /// ([`Channels::kernel_version`]).
    pub(super) kernel_version: u32,
}

/// The login stack's outcome, said later at the print site, and the run-unvouched endpoint.
pub(super) struct Login {
    pub(super) ready: bool,
    pub(super) password: [u8; PASSWORD_HEX_LEN],
    pub(super) run_unvouched: Option<u64>,
}

/// What the progenitor keeps past the giveaway: the run-unvouched endpoint it placed in the shell,
/// its two bounded budgets, the console's arena and the remainder pool.
pub(super) struct Kept {
    pub(super) run_unvouched: u64,
    pub(super) own_ut: u64,
    pub(super) table_generations: u64,
    /// **The console session's arena**: the progenitor's copy of the shell's budget (fork 3 A of
    /// nifeos/nife#4824), which the spawn service splits each console job's region from.
    pub(super) console_arena: u64,
    /// Every page of the root that nothing above took, or `None` when nothing was left.
    pub(super) remainder_pool: Option<u64>,
    /// The boot shell's session ledger page, which the spawn service rewrites ([`LedgerSource`]).
    pub(super) shell_ledger: Option<LedgerSource>,
}

/// Borrow the archive the kernel mapped, give back the loader's scratch pages, check the
/// measurement table against the kernel's base digest and read it. Returns the archive and the
/// table, which is empty, and so vouches for nothing, when its bytes are not UTF-8. A table the
/// base digest does not name stops the boot here, with the reason on the UART (`uart_shape` is the
/// register shape the kernel passed). See `nifeos/record:notes/system-initializer/the-boot-order.md`.
#[inline(never)]
pub(super) fn open_archive(
    g: &Endowed,
    initial_ramdisk_len: u64,
    uart_shape: u64,
) -> (nifefs::Fs<'static>, &'static str) {
    let len = initial_ramdisk_len as usize;
    // SAFETY: the kernel mapped `initial_ramdisk_len` bytes of reserved RAM, read-only, at
    // INITIAL_RAMDISK_VIRTUAL_ADDRESS. It is reserved memory that outlives every process, so the borrow is
    // honest for the whole boot.
    let archive: &'static [u8] =
        unsafe { core::slice::from_raw_parts(INITIAL_RAMDISK_VIRTUAL_ADDRESS as *const u8, len) };
    let Ok(fs) = nifefs::Fs::parse(archive) else {
        fail()
    };

    // Before anything is built, so no boot server's page is ever left mapped here.
    if g.granted(g.own_space) {
        process_builder::give_up_scratch_through(g.own_space);
    }

    // Before the first read of the table, so nothing below acts on bytes the kernel's base digest
    // does not name (milestone 695 (the kernel trusts two digests handed to
    // it by the loader), part 1).
    base_digest::require_base_digest(g, g.untyped, &fs, uart_shape);

    // Bytes that are not UTF-8 are the empty table, which vouches for nothing.
    let table = fs
        .read(measured_boot::PROGRAM_MEASUREMENTS)
        .and_then(|b| core::str::from_utf8(b).ok())
        .unwrap_or("");
    (fs, table)
}

/// The measured pass: every boot component, the package catalog, the index sources, and the blobs
/// `login` is handed, read and checked against `table` while the archive is still ours. An entry
/// the table refuses reads as absent. What each absence costs is in
/// `nifeos/record:notes/system-initializer/the-boot-order.md`.
#[inline(never)]
pub(super) fn read_boot_programs(fs: &nifefs::Fs<'static>, table: &str) -> BootPrograms {
    // What `package install` checks a digest against; empty vouches for no package.
    let catalog = fs
        .read(package_archive::CATALOG)
        .filter(|bytes| {
            measured_boot::verify_in_manifest(table, package_archive::CATALOG, bytes).is_ok()
        })
        .and_then(|b| core::str::from_utf8(b).ok())
        .unwrap_or("");
    // Where the image says its index is; empty names no source.
    let index_sources = fs
        .read(package_index::SOURCES_ENTRY)
        .filter(|bytes| {
            measured_boot::verify_in_manifest(table, package_index::SOURCES_ENTRY, bytes).is_ok()
        })
        .and_then(|b| core::str::from_utf8(b).ok())
        .unwrap_or("");

    let con_elf = measured(fs, table, "console");
    let log_elf = measured(fs, table, "system_log").elf;
    let in_elf = measured(fs, table, "input");
    let td_elf = measured(fs, table, "line_editor");
    let ts_elf = measured(fs, table, "terminal_supervisor");
    let sh_elf = measured(fs, table, "swish");
    let sink_elf = measured(fs, table, "terminal_sink_caretaker").elf;
    let ent_elf = measured(fs, table, "entropy").elf;
    let net_elf = measured(fs, table, "net_stack").elf;
    // The graphical stack's programs are measured in `graphical_terminal_grants`, not here: three
    // more `static_elf::Elf`s in `boot`'s frame overflow the progenitor's stack.

    let cred_elf = measured(fs, table, "credentialer").elf;
    let idp_elf = measured(fs, table, "identity_provisioner").elf;
    let login_elf = measured(fs, table, "login").elf;
    let audit_elf = measured(fs, table, "login_audit_receiver").elf;
    let reaper_elf = measured(fs, table, "job_undertaker");
    let care_elf = measured(fs, table, "fs_subtree_caretaker").elf;
    let set_elf = measured(fs, table, "fs_nameset_caretaker").elf;
    // `false` on any doubt, so every doubt ends in a caretaker.
    let fs_scoped = subtree_grants(
        measured(fs, table, super::file_service_tree::FILE_SERVER)
            .elf
            .as_ref(),
    );
    // `login` cannot read the archive, so it is handed the caretaker's bytes; empty when unvouched,
    // and then `login` denies every login.
    let care_blob: &[u8] = if care_elf.is_some() {
        fs.read("fs_subtree_caretaker").unwrap_or(&[])
    } else {
        &[]
    };
    // Both or neither: without them `login` answers `SCHEDULE` as a plain login.
    let (keeper_blob, timetable_blob): (&[u8], &[u8]) = match (
        measured(fs, table, "user_timetable_keeper").elf.is_some(),
        measured(fs, table, "timetable").elf.is_some(),
        fs.read("user_timetable_keeper"),
        fs.read("timetable"),
    ) {
        (true, true, Some(session), Some(timetable)) => (session, timetable),
        _ => (&[], &[]),
    };
    BootPrograms {
        catalog,
        index_sources,
        con_elf,
        log_elf,
        in_elf,
        td_elf,
        ts_elf,
        sh_elf,
        sink_elf,
        ent_elf,
        net_elf,
        login: LoginPrograms {
            cred_elf,
            idp_elf,
            login_elf,
            audit_elf,
            care_blob,
            keeper_blob,
            timetable_blob,
        },
        reaper_elf,
        care_elf,
        set_elf,
        fs_scoped,
    }
}

/// Measure and parse the programs the shell can spawn, before the giveaway, so the announcement
/// can name the refusals. Returns the programs, the ones the archive has no entry for, and the
/// names the table refused; an entry the archive lacks is never a refusal.
#[inline(never)]
pub(super) fn measure_spawnable(fs: &nifefs::Fs<'static>, table: &str) -> Spawnable {
    let mut progs: [Option<static_elf::Elf>; program_table::PROGRAM_COUNT] =
        core::array::from_fn(|_| None);
    let mut refused = [""; program_table::PROGRAM_COUNT];
    let mut refused_n = 0usize;
    let mut absent = [false; program_table::PROGRAM_COUNT];
    for (id, slot) in progs.iter_mut().enumerate() {
        let Some(name) = Program::from_id(id as u64).and_then(archive_name) else {
            continue;
        };
        absent[id] = fs.read(name).is_none();
        let found = measured(fs, table, name);
        if found.unvouched {
            refused[refused_n] = name;
            refused_n += 1;
        }
        *slot = found.elf;
    }
    Spawnable {
        progs,
        absent,
        refused,
        refused_n,
    }
}

/// Free the test roles' grants, then settle every kernel-granted device before the terminal
/// plumbing's peak: the display verdict, the firmware screen, entropy, the network and the name
/// resolver. Every device trio is released here, built or not. See
/// `nifeos/record:notes/system-initializer/the-boot-order.md`, "The boot order is the capability table's budget".
#[inline(never)]
pub(super) fn start_device_services(
    g: &Endowed,
    ut: u64,
    fs: &nifefs::Fs<'static>,
    table: &str,
    ent_elf: Option<&static_elf::Elf<'static>>,
    net_elf: Option<&static_elf::Elf<'static>>,
) -> DeviceServices {
    // First: only these slots matter, and every peak below is lower without them.
    for &c in g.for_test_roles {
        capability_delete(c);
    }

    let screen = graphical_terminal_grants(fs, table, g, ut);
    let has_screen = g.granted(g.disp_term_ep);

    // Entropy and the network before the terminal plumbing is retyped: their trios are kernel
    // grants, and held across the plumbing's six retypes they raise the early peak.
    let entropy = start_entropy(g, ut, ent_elf);
    let (network, spawn_endpoint) = start_network(g, ut, net_elf);
    let resolver = build_domain_name_resolver_for_boot((fs, table, ut), network, entropy.client);
    DeviceServices {
        screen,
        has_screen,
        entropy,
        network,
        spawn_endpoint,
        resolver,
    }
}

/// Build the entropy service on a virtio-rng device, or, with none, on the CPU's seed instruction
/// when the boot information page names this architecture's. Neither is a failure when absent.
/// Returns whether entropy is ready, whether it came from the instruction, and the request
/// endpoint, which is kept for the life of the boot: `credentialer` and every child declaring
/// [`moho_abi::grant::Manifest::entropy`] get a view of it. See
/// `nifeos/record:notes/system-initializer/the-boot-order.md`, "The device services".
#[inline(never)]
fn start_entropy(g: &Endowed, ut: u64, ent_elf: Option<&static_elf::Elf<'static>>) -> Entropy {
    // No terminal is mapped yet, so the outcome is carried as data and announced later.
    let Some(ent_program) = ent_elf else {
        return Entropy {
            ready: false,
            from_instruction: false,
            client: None,
        };
    };
    if g.devices.entropy.is_some() {
        let client = start_virtual_io_entropy(g, ut, ent_program);
        return Entropy {
            ready: client.is_some(),
            from_instruction: false,
            client,
        };
    }
    let client = start_instruction_entropy(g, ut, ent_program);
    Entropy {
        ready: client.is_some(),
        from_instruction: client.is_some(),
        client,
    }
}

/// Build `entropy` in instruction mode when the boot information page names
/// [`boot_information_contract::seed_instruction::NATIVE`], and wait for its proof of life.
/// `Some(request)` exactly when the service answered `READY`; an all-zero first draw is a refusal
/// with no fallback generator (DECISIONS §137 (a hardware TRNG with no published health-test
/// claim) option A). The service holds two endpoints and nothing else: no device, no DMA page, no
/// interrupt.
#[inline(never)]
fn start_instruction_entropy(
    g: &Endowed,
    ut: u64,
    ent_program: &static_elf::Elf<'static>,
) -> Option<u64> {
    if g.devices.seed_instruction.is_none()
        || g.devices.seed_instruction != boot_information_contract::seed_instruction::NATIVE
    {
        return None;
    }
    let request = must(retype_into_kernel_object_from(
        ut,
        moho_abi::object_type::RENDEZVOUS,
    ));
    let ready = must(retype_into_kernel_object_from(
        ut,
        moho_abi::object_type::RENDEZVOUS,
    ));
    let entropy = must(build_child(
        ut,
        ut,
        ent_program,
        &ChildEndowment {
            capabilities: &[
                (request, moho_abi::rights::READ),
                (ready, moho_abi::rights::WRITE),
            ],
            stack_pages: CHILD_STACK_PAGES,
            ..ChildEndowment::new(Retention::Nothing)
        },
    ));
    must_ok(start_child(entropy, RNG_MODE_INSTRUCTION, 0, 0));
    let (verdict, _, _) = receive(ready);
    capability_delete(ready);
    if verdict == moho_abi::entropy::READY {
        Some(request)
    } else {
        capability_delete(request);
        None
    }
}

/// Build `entropy` on the virtio-rng trio the page names, if it names one, and wait for its proof of life. `Some(request)`
/// exactly when the service answered `READY`; every path releases the trio, and every path but
/// that one releases `request`.
#[inline(never)]
fn start_virtual_io_entropy(
    g: &Endowed,
    ut: u64,
    ent_program: &static_elf::Elf<'static>,
) -> Option<u64> {
    let (rng, rng_interrupt, rng_dma) = match g.devices.entropy? {
        DeviceGrant::Mediated([rng, rng_interrupt, rng_dma]) => (rng, rng_interrupt, rng_dma),
        DeviceGrant::Direct(device) => return start_direct_entropy(g, ut, ent_program, &device),
    };
    if map_page_frame(rng_dma, RNG_DMA_PEEK_VA, true, ut) {
        // SAFETY: just mapped read/write, one page, ours alone until entropy is built and holds
        // its own copy of the same frame;
        // `DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET` is inside it and
        // outside entropy's own ring-and-buffer layout (that constant's own doc).
        let direct_memory_access_phys = unsafe {
            core::ptr::read_unaligned(
                (RNG_DMA_PEEK_VA as *const u8)
                    .add(DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET as usize)
                    .cast::<u64>(),
            )
        };
        // Read; the page is entropy's from here, so our view of it goes (milestone 95).
        process_builder::give_up_own_page(RNG_DMA_PEEK_VA);
        let request = must(retype_into_kernel_object_from(
            ut,
            moho_abi::object_type::RENDEZVOUS,
        ));
        let ready = must(retype_into_kernel_object_from(
            ut,
            moho_abi::object_type::RENDEZVOUS,
        ));
        let entropy = must(build_child(
            ut,
            ut,
            ent_program,
            &ChildEndowment {
                capabilities: &[
                    (request, moho_abi::rights::READ),
                    (rng_interrupt, moho_abi::rights::READ),
                    (rng, moho_abi::rights::WRITE),
                    (ready, moho_abi::rights::WRITE),
                ],
                maps: &[(RNG_DMA_VA, rng_dma, moho_abi::address_space::MAP_READ_WRITE)],
                stack_pages: CHILD_STACK_PAGES,
                ..ChildEndowment::new(Retention::Nothing)
            },
        ));
        must_ok(start_child(
            entropy,
            RNG_MODE_VIRTUAL_IO,
            direct_memory_access_phys,
            0,
        ));
        capability_delete(rng_interrupt);
        capability_delete(rng);
        capability_delete(rng_dma);
        // `READY` comes after the service's first bufferful from the device.
        let (verdict, _, _) = receive(ready);
        capability_delete(ready);
        let entropy_ready = verdict == moho_abi::entropy::READY;
        if entropy_ready {
            Some(request)
        } else {
            capability_delete(request);
            None
        }
    } else {
        capability_delete(rng_interrupt);
        capability_delete(rng);
        capability_delete(rng_dma);
        None
    }
}

/// Build `entropy` on a virtio-rng function granted direct: its registers, its DMA run and its
/// device handoff record mapped and listed on its startup page, the interrupt in slot 1 and the
/// readiness endpoint in the two slots after, as the kernel's own start of the service lays them
/// out. The function is reset first so it is quiet and nothing earlier can reach it. `Some(request)`
/// exactly when the service answered `READY`. The grant's capabilities are released on every path.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1203-runners-virtio-pci.
#[inline(never)]
fn start_direct_entropy(
    g: &Endowed,
    ut: u64,
    ent_program: &static_elf::Elf<'static>,
    device: &DirectGrant,
) -> Option<u64> {
    if device.reset(g.grants.own_space).is_err() {
        DeviceGrant::Direct(*device).drop();
        return None;
    }
    let request = must(retype_into_kernel_object_from(
        ut,
        moho_abi::object_type::RENDEZVOUS,
    ));
    let ready = must(retype_into_kernel_object_from(
        ut,
        moho_abi::object_type::RENDEZVOUS,
    ));
    let entropy = must(build_child(
        ut,
        ut,
        ent_program,
        &ChildEndowment {
            capabilities: &[
                (request, moho_abi::rights::READ),
                (device.interrupt, moho_abi::rights::READ),
                (ready, moho_abi::rights::WRITE),
                (ready, moho_abi::rights::WRITE),
            ],
            maps: &device.maps(),
            windows: &device.windows(),
            stack_pages: CHILD_STACK_PAGES,
            ..ChildEndowment::new(Retention::Nothing)
        },
    ));
    // The role in the device handoff record is the mode, and the record the physical base.
    must_ok(start_child(entropy, 0, 0, 0));
    DeviceGrant::Direct(*device).drop();
    // `READY` comes after the service's first bufferful from the device.
    let (verdict, _, _) = receive(ready);
    capability_delete(ready);
    if verdict == moho_abi::entropy::READY {
        Some(request)
    } else {
        capability_delete(request);
        None
    }
}

/// Build `net_stack` on a granted virtio-net device, or take the stack the kernel built on an
/// `e1000e`. Neither waits for DHCP: the lease reaches the spawn loop on the spawn endpoint,
/// badged [`spawn_protocol::LEASE_BADGE`], whenever it comes (milestone 1180). Returns the stack's
/// endpoint and the spawn endpoint, both `None` on a boot with no network. The NIC trio is
/// released on every path. See `nifeos/record:notes/system-initializer/the-boot-order.md`, "The
/// device services".
#[inline(never)]
fn start_network(
    g: &Endowed,
    ut: u64,
    net_elf: Option<&static_elf::Elf<'static>>,
) -> (Option<u64>, Option<u64>) {
    if let Some(trio) = g.devices.network {
        let mut built = (None, None);
        if let Some(net_program) = net_elf {
            let spawn_endpoint = must(retype_into_kernel_object_from(
                ut,
                moho_abi::object_type::RENDEZVOUS,
            ));
            let report = must(client_windows::badged(
                spawn_endpoint,
                spawn_protocol::LEASE_BADGE,
            ));
            built = (
                Some(build_net_stack(ut, net_program, trio, report)),
                Some(spawn_endpoint),
            );
            capability_delete(report);
        }
        drop_capabilities(&trio);
        built
    } else if g.granted(g.net_stack_ep) {
        (Some(g.net_stack_ep), Some(g.net_stack_report))
    } else {
        (None, None)
    }
}

/// Retype the terminal plumbing and build what prints: the console, the system log service and
/// the line discipline. The pair is the console's two device facts: whether the kernel wired a
/// screen, and the UART's register shape (`moho_abi::uart`). Returns, once the line discipline is serving, the terminal endpoint, which the
/// line discipline serves and every keystroke source and the shell hold `WRITE` on
/// (`nifeos/record:notes/terminal-contract.md`), the shell's two pages, and the console's request
/// endpoint.
#[inline(never)]
pub(super) fn start_terminal_stack(
    g: &Endowed,
    ut: u64,
    (has_screen, uart_shape): (bool, u64),
    con_elf: &static_elf::Elf<'static>,
    log_elf: Option<&static_elf::Elf<'static>>,
    ts_elf: &static_elf::Elf<'static>,
    td_bytes: &[u8],
) -> Terminal {
    let request = must(retype_into_kernel_object_from(
        ut,
        moho_abi::object_type::RENDEZVOUS,
    ));
    let reply = must(retype_into_kernel_object_from(
        ut,
        moho_abi::object_type::RENDEZVOUS,
    ));
    let con_shared = must(retype_page_frame(ut)); // line_editor -> console text

    start_console(
        g,
        ut,
        con_elf,
        has_screen,
        uart_shape,
        [request, reply, con_shared],
    );
    start_system_log(g, ut, log_elf, request);

    // Retyped with full rights, so narrowed views can be delegated. After the log service, whose
    // build is the table's peak: these three slots would be on top of it.
    let term_out = must(retype_page_frame(ut)); // shell -> line_editor text and prompts
    let term_in = must(retype_page_frame(ut)); // line_editor -> shell completed lines

    let term_ep = must(retype_into_kernel_object_from(
        ut,
        moho_abi::object_type::RENDEZVOUS,
    ));

    // The console's only client; everyone else prints through the line discipline, but for
    // the kernel's lines, the lease's and the supervision tree's, which arrive as kernel lines.
    build_terminal(
        ut,
        ut,
        ts_elf,
        td_bytes,
        LINE_EDITOR_MODE_CONSOLE,
        &[
            (
                term_ep,
                moho_abi::rights::READ | moho_abi::rights::WRITE | moho_abi::rights::GRANT,
            ),
            (request, moho_abi::rights::WRITE | moho_abi::rights::GRANT),
            (con_shared, moho_abi::rights::READ | moho_abi::rights::WRITE), // it fills what the console reads
            (term_out, moho_abi::rights::READ),
            (term_in, moho_abi::rights::READ | moho_abi::rights::WRITE),
            (reply, moho_abi::rights::READ | moho_abi::rights::GRANT),
        ],
    );

    // Both children hold their own copies; freed now to lower the shell's peak. The request
    // endpoint stays, for the lease's lines and the tree's reports, as a copy badged
    // as this process's: the unbadged one could splice with the log service's lines.
    let console = must(badged(
        request,
        system_log_contract::console::Sender::Progenitor.badge(),
    ));
    for c in [reply, con_shared, request] {
        capability_delete(c);
    }
    // `build_terminal` starts the supervisor, which builds and configures `line_editor` on another
    // core. A CALL is answered only once `line_editor` serves, so this waits for its address space
    // and current-CPU page frame to be allocated before the boot self-test's `budget` check
    // brackets the machine's free-frame count. The reply's count is not needed.
    let probe = moho_abi::terminal::request(moho_abi::terminal::Operation::INTERRUPT_COUNT, 0)
        .expect("INTERRUPT_COUNT takes count 0");
    let _ = call(term_ep, probe, 0);
    Terminal {
        ep: term_ep,
        out: term_out,
        input: term_in,
        console,
    }
}

/// Build and start the console server on the UART, with the firmware screen's terminal and a
/// batching pair (a notification and a timer) beside it when `has_screen`. The UART is mapped on
/// aarch64 and riscv64 and held as COM1's port range on x86. Slot 2 is the screen's endpoint and
/// slots 3 and 4 the batching pair; the port range lands after them. The screen pair and the
/// batching pair are deleted here once the console holds them. See
/// `nifeos/record:notes/system-initializer/the-boot-order.md`, "The terminal stack and the shell".
#[inline(never)]
fn start_console(
    g: &Endowed,
    ut: u64,
    con_elf: &static_elf::Elf<'static>,
    has_screen: bool,
    uart_shape: u64,
    [request, reply, con_shared]: [u64; 3],
) {
    let mut con_batch = (0, 0);
    if has_screen {
        let notified = must(retype_into_kernel_object_from(
            ut,
            moho_abi::object_type::NOTIFICATION,
        ));
        let timer = must(retype_into_kernel_object_from(
            ut,
            moho_abi::object_type::TIMER,
        ));
        con_batch = (notified, timer);
    }
    let mut con_capabilities = [(0, 0); 6];
    let mut con_maps = [(0, 0, 0); 3];
    let (mut capability_count, mut nmaps) = (0, 0);
    for capability in [
        (request, moho_abi::rights::READ),
        (reply, moho_abi::rights::WRITE),
    ] {
        con_capabilities[capability_count] = capability;
        capability_count += 1;
    }
    con_maps[nmaps] = (
        CON_SHARED_VA,
        con_shared,
        moho_abi::address_space::MAP_READ_ONLY,
    );
    nmaps += 1;
    if has_screen {
        con_capabilities[capability_count] = (g.disp_term_ep, moho_abi::rights::WRITE);
        capability_count += 1;
        // `READ | WRITE` on the notification: WAIT/POLL and the SIGNAL an armed timer makes of
        // it. `WRITE` on the timer: ARM and CANCEL.
        con_capabilities[capability_count] = (
            con_batch.0,
            moho_abi::rights::READ | moho_abi::rights::WRITE,
        );
        capability_count += 1;
        con_capabilities[capability_count] = (con_batch.1, moho_abi::rights::WRITE);
        capability_count += 1;
        con_maps[nmaps] = (
            CON_SCREEN_OUT_VA,
            g.disp_term_page,
            moho_abi::address_space::MAP_READ_WRITE,
        );
        nmaps += 1;
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        // Read/write: a `DeviceFrame` maps as the mode says (decision 1128 step 10).
        con_maps[nmaps] = (
            CON_UART_VA,
            g.devices.uart[0],
            moho_abi::address_space::MAP_READ_WRITE,
        );
        nmaps += 1;
    }
    #[cfg(target_arch = "x86_64")]
    {
        con_capabilities[capability_count] = (g.devices.uart[0], moho_abi::rights::WRITE); // COM1's port range, held not mapped
        capability_count += 1;
    }
    let con = must(build_child(
        ut,
        ut,
        con_elf,
        &ChildEndowment {
            capabilities: &con_capabilities[..capability_count],
            maps: &con_maps[..nmaps],
            stack_pages: CHILD_STACK_PAGES,
            ..ChildEndowment::new(Retention::Nothing)
        },
    ));
    // Between build and start: before the build there is no thread, and `start_child` deletes our
    // `ThreadControlBlock`.
    if has_screen {
        must_ok(user_mode_runtime::notification_bind(con_batch.0, con.tcb) >= 0);
    }
    // The second word is the UART's register shape (`moho_abi::uart`), which the console needs before
    // its first byte: with the wrong stride it waits on a status bit at the wrong address.
    must_ok(start_child(
        con,
        if has_screen { CONSOLE_MODE_SCREEN } else { 0 },
        uart_shape,
        0,
    ));
    // The binding lives in the objects, not in our copies of them.
    if has_screen {
        capability_delete(g.disp_term_ep);
        capability_delete(g.disp_term_page);
        capability_delete(con_batch.0);
        capability_delete(con_batch.1);
    }
}

/// Build the system log service, draining the kernel's ring into the console through `request`,
/// when the archive has it and the kernel granted the ring, its cursor and its notification. Built
/// right after the console, because until it attaches the kernel prints for itself and can splice
/// with the console's bytes (§175 (where the kernel's own output goes once userspace owns the
/// console), ruling B). The ring's grants are released either way.
#[inline(never)]
fn start_system_log(
    g: &Endowed,
    ut: u64,
    log_elf: Option<&static_elf::Elf<'static>>,
    request: u64,
) {
    if let Some(log_program) = log_elf
        && g.granted(g.kernel_ring)
        && g.granted(g.kernel_ring_cursor)
        && g.granted(g.kernel_ring_notification)
    {
        let intake = must(retype_into_kernel_object_from(
            ut,
            moho_abi::object_type::RENDEZVOUS,
        ));
        let timer = must(retype_into_kernel_object_from(
            ut,
            moho_abi::object_type::TIMER,
        ));
        // The same `WRITE` the child would hold on the unbadged endpoint: the badge adds no right.
        let console = must(badged(
            request,
            system_log_contract::console::Sender::SystemLog.badge(),
        ));
        let log = must(build_child(
            ut,
            ut,
            log_program,
            &ChildEndowment {
                capabilities: &[
                    (intake, moho_abi::rights::READ),
                    (
                        g.kernel_ring_notification,
                        moho_abi::rights::READ | moho_abi::rights::WRITE,
                    ),
                    (timer, moho_abi::rights::WRITE),
                    (console, moho_abi::rights::WRITE),
                ],
                maps: &[
                    (
                        LOG_RING_VA,
                        g.kernel_ring,
                        moho_abi::address_space::MAP_READ_ONLY,
                    ),
                    (
                        LOG_CURSOR_VA,
                        g.kernel_ring_cursor,
                        moho_abi::address_space::MAP_READ_WRITE,
                    ),
                ],
                stack_pages: CHILD_STACK_PAGES,
                ..ChildEndowment::new(Retention::Nothing)
            },
        ));
        // In the window between build and start, as the console's batching notification is.
        must_ok(user_mode_runtime::notification_bind(g.kernel_ring_notification, log.tcb) >= 0);
        must_ok(start_child(log, LOG_MODE_KERNEL, 0, 0));
        // No log writer registers yet, so the intake is not kept (the service's BUGS).
        capability_delete(intake);
        capability_delete(timer);
        capability_delete(console);
    }
    // Either way, so none is carried across the login block's peak. Only what was granted: an
    // empty one's slot may hold a retyped object by now.
    for slot in [
        g.kernel_ring,
        g.kernel_ring_cursor,
        g.kernel_ring_notification,
    ] {
        if g.granted(slot) {
            capability_delete(slot);
        }
    }
}

/// Halt, saying why through the console, when `input`, `swish` or `job_undertaker` is not the
/// one measured (§219 (how the shell names an installed program to the spawner)). Runs once the
/// console and the line discipline are up and before anything unmeasured is built; returns only
/// when all three are vouched for.
#[inline(never)]
pub(super) fn refuse_unvouched(
    ut: u64,
    term: Terminal,
    in_elf: &measured_boot::Verdict<'static>,
    sh_elf: &measured_boot::Verdict<'static>,
    reaper_elf: &measured_boot::Verdict<'static>,
) {
    let unvouched: [&str; 3] = [
        if in_elf.unvouched { "input" } else { "" },
        if sh_elf.unvouched { "swish" } else { "" },
        if reaper_elf.unvouched {
            "job_undertaker"
        } else {
            ""
        },
    ];
    if unvouched.iter().any(|n| !n.is_empty()) {
        // The shell's output page, mapped here so the refusal can be read.
        if let Some(window) = OutputWindow::map(term, ut) {
            let mut buf = [0u8; SENTENCE];
            window.announce(sentence(
                &mut buf,
                b"progenitor: cannot vouch for",
                &unvouched,
                b"; halting rather than building an unmeasured system\n",
            ));
        }
        fail()
    }
}

/// Build the keystroke sources: the input driver on the UART receive interrupt, and `WRITE` on
/// `term_ep` sent to a USB keyboard driver when the kernel started one. Both feed one line
/// discipline. Then the UART's device and interrupt are deleted, since no later child may get
/// them. See `nifeos/record:notes/system-initializer/the-boot-order.md`, "The terminal stack and the shell".
#[inline(never)]
pub(super) fn start_keystroke_sources(
    g: &Endowed,
    ut: u64,
    in_elf: &static_elf::Elf<'static>,
    term_ep: u64,
    uart_shape: u64,
) {
    #[cfg(not(target_arch = "x86_64"))]
    let (in_capabilities, in_maps): EndowmentSlices = (
        &[
            (term_ep, moho_abi::rights::WRITE),
            (g.devices.uart[1], moho_abi::rights::READ),
        ],
        &[(
            IN_UART_VA,
            g.devices.uart[0],
            moho_abi::address_space::MAP_READ_WRITE,
        )],
    );
    #[cfg(target_arch = "x86_64")]
    let (in_capabilities, in_maps): EndowmentSlices = (
        &[
            (term_ep, moho_abi::rights::WRITE),
            (g.devices.uart[1], moho_abi::rights::READ),
            (g.devices.uart[0], moho_abi::rights::WRITE), // COM1's port range, read by the TSS I/O bitmap
        ],
        &[],
    );
    let input = must(build_child(
        ut,
        ut,
        in_elf,
        &ChildEndowment {
            capabilities: in_capabilities,
            maps: in_maps,
            stack_pages: CHILD_STACK_PAGES,
            ..ChildEndowment::new(Retention::Nothing)
        },
    ));
    must_ok(start_child(input, uart_shape, 0, 0)); // the console's register shape, `moho_abi::uart`

    // The driver receives on its attach endpoint before anything else, so this send cannot hang.
    if g.granted(g.usb_keyboard_attach) {
        must_ok(send_capability(g.usb_keyboard_attach, term_ep, moho_abi::rights::WRITE, 0) >= 0);
        capability_delete(g.usb_keyboard_attach);
    }

    // Before the shell is built, and so that no later child can be handed the UART.
    capability_delete(g.devices.uart[0]);
    capability_delete(g.devices.uart[1]);
}

/// Retype the spawn channel and the supervision endpoint, after the drivers are built: held
/// through the driver builds, they would raise the early peak. The progenitor keeps `deaths` only
/// for its `GRANT`, to place a `READ` view in each job's fault slot; `job_undertaker` receives
/// on it. `early_spawn_endpoint` is the one the network took early, which the stack's lease
/// report is a badged copy of ([`DeviceServices::spawn_endpoint`]).
#[inline(never)]
pub(super) fn retype_spawn_channel(ut: u64, early_spawn_endpoint: Option<u64>) -> SpawnChannel {
    let spawn_ep = early_spawn_endpoint.unwrap_or_else(|| {
        must(retype_into_kernel_object_from(
            ut,
            moho_abi::object_type::RENDEZVOUS,
        ))
    });
    let result_ep = must(retype_into_kernel_object_from(
        ut,
        moho_abi::object_type::RENDEZVOUS,
    ));
    let deaths = must(retype_into_kernel_object_from(
        ut,
        moho_abi::object_type::RENDEZVOUS,
    ));
    SpawnChannel {
        spawn_ep,
        result_ep,
        deaths,
    }
}

/// Build the shell, not yet started, with its terminal, spawn channel, budget, filesystem, clock
/// and configuration page. The file service is slot 4 when the boot has one; the clock is last, so
/// the shell is told its slot. Clock and configuration are `READ` without `GRANT` (§43 (reading the
/// clock is a page, setting it is a page you may write)), and the configuration page is placed at
/// [`moho_abi::grant::SHELL_CONFIGURATION_SLOT`] after the build. Returns the child and the clock's
/// slot. See `nifeos/record:notes/system-initializer/the-boot-order.md`, "The terminal stack and the shell".
#[inline(never)]
pub(super) fn build_shell(
    w: &Wiring,
    sh_elf: &static_elf::Elf<'static>,
    chan: SpawnChannel,
    sh_budget: u64,
) -> (supervision_contract::Child, u64, Option<LedgerSource>) {
    let (g, ut, with_fs) = (w.g, w.ut, w.with_fs);
    // The shell's own region, the arena's first carve: its heap, endpoints, timer and window
    // tables come out of it, and nothing is split from it. Every job's region is asked of the
    // spawn service, so the shell holds no budget to build a job from.
    let own_region = must(memory_region_split(
        sh_budget,
        spawn_protocol::SHELL_OWN_REGION_PAGES,
    ));
    let mut sh_capabilities = [(0u64, 0u64); 6];
    let mut sh_maps = [(0u64, 0u64, 0u64); 5];
    let mut capability_count = 0usize;
    let mut n_maps = 0usize;
    sh_capabilities[capability_count] = (w.term.ep, moho_abi::rights::WRITE);
    capability_count += 1;
    sh_capabilities[capability_count] = (chan.spawn_ep, moho_abi::rights::WRITE);
    capability_count += 1;
    sh_capabilities[capability_count] = (chan.result_ep, moho_abi::rights::READ);
    capability_count += 1;
    // Every right: what the shell retypes carries its region's rights, and it lends them on.
    sh_capabilities[capability_count] = (own_region, moho_abi::rights::ALL);
    capability_count += 1;
    sh_maps[n_maps] = (
        SH_OUT_VA,
        w.term.out,
        moho_abi::address_space::MAP_READ_WRITE,
    ); // text and prompts
    n_maps += 1;
    sh_maps[n_maps] = (
        LINE_VA,
        w.term.input,
        moho_abi::address_space::MAP_READ_ONLY,
    ); // completed lines
    n_maps += 1;
    // A slice of window 0, never the pool, which would hand the shell every client's window.
    let sh_window = if with_fs {
        window_zero(Fs {
            ep: g.fs_ep,
            page: g.fs_page,
        })
    } else {
        None
    };
    if let Some(zero) = sh_window {
        sh_capabilities[capability_count] = (zero.ep, moho_abi::rights::WRITE);
        capability_count += 1;
        sh_maps[n_maps] = (SH_FS_VA, zero.page, moho_abi::address_space::MAP_READ_WRITE);
        n_maps += 1;
    }
    sh_capabilities[capability_count] = (g.clock_page, moho_abi::rights::READ);
    capability_count += 1;
    sh_maps[n_maps] = (
        SH_CLOCK_VA,
        g.clock_page,
        moho_abi::address_space::MAP_READ_ONLY,
    );
    n_maps += 1;
    // Mapped for `capabilities` to read; its capability goes at a named slot after the build, because the
    // list's slots move with what the boot granted.
    sh_maps[n_maps] = (
        moho_abi::grant::SHELL_CONFIGURATION_VIRTUAL_ADDRESS.get(),
        g.config_page,
        moho_abi::address_space::MAP_READ_ONLY,
    );
    n_maps += 1;
    // `build_child` fills the table from zero, so the clock's slot is the count before it.
    let sh_clock_slot: u64 = capability_count as u64 - 1;
    // Not started: the giveaway's negative control is printed through the shell's output page.
    let shell = must(build_child(
        ut,
        ut,
        sh_elf,
        &ChildEndowment {
            capabilities: &sh_capabilities[..capability_count],
            maps: &sh_maps[..n_maps],
            stack_pages: SHELL_STACK_PAGES,
            ..ChildEndowment::new(Retention::Nothing)
        },
    ));
    // **The shell's session ledger page** (nifeos/nife#4824, fork 9a): one frame retyped from the
    // shell's own budget and placed `READ | GRANT` at its named slot before it starts, so its
    // `_start` probe is sound. Our copy of the budget stays beside the frame (it is also the console
    // session's arena below): nothing narrows a capability within this table, and the spawn service
    // asks the budget `USAGE` before each job that carries the page. A budget that cannot pay for
    // the frame leaves the shell with no page, and its jobs say so.
    let ledger = retype_page_frame(sh_budget).ok().and_then(|frame| {
        let placed = place_at(
            shell.tcb,
            frame,
            moho_abi::rights::READ | moho_abi::rights::GRANT,
            spawn_protocol::ledger_page::SHELL_SLOT,
        );
        if placed {
            Some(LedgerSource {
                frame,
                budget: sh_budget,
            })
        } else {
            capability_delete(frame);
            None
        }
    });
    // Our copy of `sh_budget` stays: it is the console session's arena (nifeos/nife#4824 J5, fork
    // 3 A), whose first carve is the shell's own region, and the spawn service splits each job's
    // region from it. The shell's region is the shell's now, so our copy of it goes.
    capability_delete(own_region);
    if let Some(zero) = sh_window {
        capability_delete(zero.page); // the slice was only the means; the shell holds the mapping
    }
    // Before the shell starts, which is what makes its `_start` probe of this slot sound.
    must_ok(place_at(
        shell.tcb,
        g.config_page,
        moho_abi::rights::READ,
        moho_abi::grant::SHELL_CONFIGURATION_SLOT,
    ));
    place_wake_notification(ut, shell.tcb);
    (shell, sh_clock_slot, ledger)
}

/// **Bind a notification to the shell's thread and place it at
/// [`spawn_protocol::SHELL_WAKE_SLOT`]** (nifeos/nife#4774, ruled 2026-12-12 (UTC)), before the
/// shell starts: `BIND` takes `WRITE` on the thread, which we hold until `start_child` and the shell
/// is never given. The shell arms a timer on it while it waits for an isolated child, so that
/// receive ends every ten milliseconds and it can read the `^C` count; milestone 103 (the
/// interrupt watch stops spinning) replaces the timer with the terminal's own signal. A boot that
/// cannot make or bind one leaves the slot empty, and the shell's wait has no bound, as before.
fn place_wake_notification(region: u64, shell_thread: u64) {
    let Ok(wake) = retype_into_kernel_object_from(region, moho_abi::object_type::NOTIFICATION)
    else {
        return;
    };
    if user_mode_runtime::notification_bind(wake, shell_thread) == 0 {
        // `READ` to drain it once the wait is over, `WRITE` to arm a timer on it.
        let _ = place_at(
            shell_thread,
            wake,
            moho_abi::rights::READ | moho_abi::rights::WRITE,
            spawn_protocol::SHELL_WAKE_SLOT,
        );
    }
    capability_delete(wake); // the shell's copy, and the binding, keep it
}

/// Hand the shell the machine statistics page (`READ | GRANT`, when [`GRANT_MACHINE_PAGE`]
/// allows), keeping no copy, and the second mounted tree's endpoint (`WRITE`, at
/// [`spawn_protocol::MOUNTED_TREE_SLOT`]). Runs before the login block, because a page held across it
/// would raise the table's highest peak. The display devices stay with the spawn service; the shell
/// gets none.
#[inline(never)]
pub(super) fn finish_shell_endowment(
    g: &Endowed,
    shell_tcb: u64,
    mounted_tree: Option<MountedTreeGrant>,
) {
    if GRANT_MACHINE_PAGE {
        must_ok(place_at(
            shell_tcb,
            g.machine_page,
            moho_abi::rights::READ | moho_abi::rights::GRANT,
            spawn_protocol::MACHINE_PAGE_SLOT,
        ));
    }
    capability_delete(g.machine_page);
    // Unbadged: the disk tree's window 0 is the frame the shell maps at [`SH_FS_VA`], sound while
    // the shell has one `CALL` in flight. Our copy stays, for the spawn service to badge per job.
    if let Some(t) = mounted_tree {
        must_ok(place_at(
            shell_tcb,
            t.ep,
            moho_abi::rights::WRITE,
            spawn_protocol::MOUNTED_TREE_SLOT,
        ));
    }
}

/// Build the terminal's sink adapter, which holds `WRITE` on the terminal and serves the sink
/// contract (`nifeos/record:notes/sink-protocol.md`), so a child can be given a place to put bytes without the
/// terminal endpoint, which would also be the keyboard. After the shell, whose build is a peak,
/// and before the giveaway, because it is a system component. Returns the sink endpoint, retyped
/// whether or not an adapter serves it. See `nifeos/record:notes/system-initializer/the-boot-order.md`.
#[inline(never)]
pub(super) fn start_sink_adapter(w: &Wiring, sink_elf: Option<&static_elf::Elf<'static>>) -> u64 {
    let (ut, term_ep) = (w.ut, w.term.ep);
    let term_sink = must(retype_into_kernel_object_from(
        ut,
        moho_abi::object_type::RENDEZVOUS,
    ));
    if let Some(elf) = sink_elf {
        let adapter = must(build_child(
            ut,
            ut,
            elf,
            &ChildEndowment {
                capabilities: &[
                    (term_sink, moho_abi::rights::READ),
                    (term_ep, moho_abi::rights::WRITE),
                ],
                stack_pages: CHILD_STACK_PAGES,
                ..ChildEndowment::new(Retention::Nothing)
            },
        ));
        // Safe to start before the shell: it has no client, and no page the announcement uses.
        must_ok(start_child(adapter, 0, 0, 0));
    }
    term_sink
}

/// Build the login stack when this boot has a filesystem, working entropy and all four programs:
/// a generated password, `credentialer`, the provisioned identity, and `login`. Returns whether
/// login is ready, the password to announce, and the run-unvouched endpoint if `login` was given
/// one. Skipped, not faulted, when anything is missing. The order is in
/// `nifeos/record:notes/system-initializer/the-boot-order.md`, "The login stack".
#[inline(never)]
pub(super) fn start_login_stack(
    w: &Wiring,
    p: &LoginPrograms,
    table: &str,
    entropy_client: Option<u64>,
) -> Login {
    let have_login_stack = w.with_fs
        && entropy_client.is_some()
        && p.cred_elf.is_some()
        && p.idp_elf.is_some()
        && p.login_elf.is_some()
        && p.audit_elf.is_some();
    let mut login_ready = false;
    let mut login_password = [0u8; PASSWORD_HEX_LEN];
    // Retyped only after `login`'s build, where this table peaks; see [`Channels::run_unvouched`].
    let mut run_unvouched: Option<u64> = None;
    if !have_login_stack {
        // The entropy endpoint is kept: the spawn service still endows it.
    } else {
        let request = entropy_client.expect("have_login_stack checked entropy_client.is_some()");

        // No unpredictable bits, no password: the block is abandoned rather than weakened.
        let mut password_bytes = [0u8; PASSWORD_BYTES];
        if !fill_entropy(request, &mut password_bytes) {
        } else {
            hex_password(&password_bytes, &mut login_password);
            login_ready = start_credential_services(
                w,
                p,
                table,
                request,
                &login_password,
                &mut run_unvouched,
            );
        }
    }
    Login {
        ready: login_ready,
        password: login_password,
        run_unvouched,
    }
}

/// Build `credentialer`, provision the generated credential through `identity_provisioner`, seal
/// the store whatever provisioning did, and build `login` once `credentialer` reports ready.
/// `true` when provisioning held. `request` stays ours: the spawn service endows it later.
#[inline(never)]
fn start_credential_services(
    w: &Wiring,
    p: &LoginPrograms,
    table: &str,
    request: u64,
    login_password: &[u8; PASSWORD_HEX_LEN],
    run_unvouched: &mut Option<u64>,
) -> bool {
    let ut = w.ut;
    let prov = must(retype_into_kernel_object_from(
        ut,
        moho_abi::object_type::RENDEZVOUS,
    ));
    let verify = must(retype_into_kernel_object_from(
        ut,
        moho_abi::object_type::RENDEZVOUS,
    ));
    let cred_ready = must(retype_into_kernel_object_from(
        ut,
        moho_abi::object_type::RENDEZVOUS,
    ));
    let prov_page = must(retype_page_frame(ut));
    let verify_page = must(retype_page_frame(ut));
    let cred_budget = must(memory_region_split(ut, CRED_BUDGET_PAGES));
    let cred_program = p.cred_elf.as_ref().expect("have_login_stack checked this");
    let cred_child = must(build_child(
        ut,
        ut,
        cred_program,
        &ChildEndowment {
            capabilities: &[
                (prov, moho_abi::rights::READ),
                (verify, moho_abi::rights::READ),
                (request, moho_abi::rights::WRITE),
                (cred_budget, moho_abi::rights::SPEND_ONLY),
                (cred_ready, moho_abi::rights::WRITE),
            ],
            maps: &[
                (
                    CRED_SVC_PROV_VA,
                    prov_page,
                    moho_abi::address_space::MAP_READ_WRITE,
                ),
                (
                    CRED_SVC_VERIFY_VA,
                    verify_page,
                    moho_abi::address_space::MAP_READ_WRITE,
                ),
            ],
            stack_pages: CRED_STACK_PAGES,
            ..ChildEndowment::new(Retention::Nothing)
        },
    ));
    must_ok(start_child(cred_child, 0, 0, 0));
    capability_delete(cred_budget);

    // `cred_ready` is not read until after the seal below: `credentialer` sends `RPT_READY` only
    // once `SEAL` ends its provisioning phase, so reading it here would never wake.
    let mut login_ready = provision_identity(w, p, prov, prov_page, login_password);
    capability_delete(prov_page);

    // Sealed whatever provisioning did: `VERIFY` answers nothing until the store is sealed.
    call(
        prov,
        credential_contract::req(credential_contract::provision::SEAL, 0, 0),
        0,
    );
    capability_delete(prov);

    // A service that failed at start-up answers too, with its own `0xDEAD_...` word.
    let (cred_rv, _, _) = receive(cred_ready);
    capability_delete(cred_ready);
    if cred_rv != CRED_RPT_READY {
        capability_delete(verify);
        capability_delete(verify_page);
        login_ready = false;
    } else {
        start_login(w, p, table, verify, verify_page, run_unvouched);
    }
    login_ready
}

/// Stage the generated credential in a scratch page, run `identity_provisioner` on it, and wipe
/// the page whatever the outcome. `true` when the provisioner reported success.
#[inline(never)]
fn provision_identity(
    w: &Wiring,
    p: &LoginPrograms,
    prov: u64,
    prov_page: u64,
    login_password: &[u8; PASSWORD_HEX_LEN],
) -> bool {
    let ut = w.ut;
    let req_frame = must(retype_page_frame(ut));
    if !map_page_frame(req_frame, PROVISION_SCRATCH_VA, true, ut) {
        capability_delete(req_frame);
        false
    } else {
        // SAFETY: just mapped read/write, one page, ours alone until it is delegated
        // on below.
        let req_slice = unsafe {
            core::slice::from_raw_parts_mut(
                PROVISION_SCRATCH_VA as *mut u8,
                credential_contract::PAGE,
            )
        };
        req_slice.fill(0);
        let placed = credential_contract::place(
            req_slice,
            DEMO_IDENTITY,
            login_password,
            credential_contract::provision::PUT,
        );
        placed.expect(
            "DEMO_IDENTITY and login_password are both well within credential_contract's \
             bounds by construction; a None here is a logic bug in this file, not a \
             runtime condition",
        );

        let idp_report =
            start_identity_provisioner(w, p, prov, req_frame, prov_page, login_password);
        let (idp_code, _, _) = receive(idp_report);
        capability_delete(idp_report);
        let login_ready = idp_code == IDP_RPT_OK;

        // SAFETY: still the same page this process mapped above, and the only writer
        // between it being staged and this wipe.
        let req_slice = unsafe {
            core::slice::from_raw_parts_mut(
                PROVISION_SCRATCH_VA as *mut u8,
                credential_contract::PAGE,
            )
        };
        credential_contract::wipe(req_slice);
        login_ready
    }
}

/// Build and start `identity_provisioner` on the staged request page, with window 0 mapped in
/// after the build. Returns the endpoint it reports on.
///
/// Window 0's page is sliced only after the build, when `req_frame` has been deleted: the login
/// block is the table's peak, and the slice spends the slot `req_frame` gave back.
#[inline(never)]
fn start_identity_provisioner(
    w: &Wiring,
    p: &LoginPrograms,
    prov: u64,
    req_frame: u64,
    prov_page: u64,
    login_password: &[u8; PASSWORD_HEX_LEN],
) -> u64 {
    let (g, ut) = (w.g, w.ut);
    let idp_report = must(retype_into_kernel_object_from(
        ut,
        moho_abi::object_type::RENDEZVOUS,
    ));
    let idp_program = p.idp_elf.as_ref().expect("have_login_stack checked this");
    let (idp_child, idp_aspace) = must(process_builder::build_child_space(
        ut,
        ut,
        idp_program,
        &ChildEndowment {
            capabilities: &[
                (prov, moho_abi::rights::WRITE),
                (g.fs_ep, moho_abi::rights::WRITE),
                (idp_report, moho_abi::rights::WRITE),
            ],
            maps: &[
                (
                    IDP_REQ_VA,
                    req_frame,
                    moho_abi::address_space::MAP_READ_WRITE,
                ),
                (
                    IDP_PROV_VA,
                    prov_page,
                    moho_abi::address_space::MAP_READ_WRITE,
                ),
            ],
            stack_pages: CHILD_STACK_PAGES,
            ..ChildEndowment::new(Retention::Nothing)
        },
    ));
    capability_delete(req_frame);
    let idp_page = must(window_page(g.fs_page, 0).ok_or(()));
    let mapped = address_space_layout_into(
        idp_aspace,
        IDP_FS_VA,
        idp_page,
        moho_abi::address_space::MAP_READ_WRITE,
    ) == 0;
    capability_delete(idp_page);
    must(mapped.then_some(()).ok_or(()));
    must(process_builder::configure_child(
        idp_child.tcb,
        idp_aspace,
        idp_program.entry(),
    ));
    must_ok(start_child(
        idp_child,
        DEMO_IDENTITY.len() as u64,
        login_password.len() as u64,
        0,
    ));
    idp_report
}

/// Build `login_audit_receiver`, then `login` itself, holding narrowed views of the file
/// service, `credentialer`'s verify endpoint, a construction budget and the terminal (`WRITE |
/// GRANT`, to hand to its first successful caller), and the blobs it builds sessions from. The
/// receiver starts first, so `login`'s blocking audit send always has one. Every wiring
/// capability of ours is deleted once `login` holds its own.
#[inline(never)]
fn start_login(
    w: &Wiring,
    p: &LoginPrograms,
    table: &str,
    verify: u64,
    verify_page: u64,
    run_unvouched: &mut Option<u64>,
) {
    let (g, ut, term_ep) = (w.g, w.ut, w.term.ep);
    let audit = start_login_audit(ut, p);

    let login_request = must(retype_into_kernel_object_from(
        ut,
        moho_abi::object_type::RENDEZVOUS,
    ));
    let login_result = must(retype_into_kernel_object_from(
        ut,
        moho_abi::object_type::RENDEZVOUS,
    ));
    let login_ut = must(memory_region_split(ut, LOGIN_CONSTRUCTION_PAGES));
    let login_program = p.login_elf.as_ref().expect("have_login_stack checked this");
    // Window 0, never the pool: `login` maps what it is handed into every session's caretaker.
    let login_page = must(window_page(g.fs_page, 0).ok_or(()));
    let login_child = must(build_child(
        ut,
        ut,
        login_program,
        &ChildEndowment {
            capabilities: &[
                (login_request, moho_abi::rights::READ),
                (
                    login_result,
                    moho_abi::rights::WRITE | moho_abi::rights::GRANT,
                ),
                (verify, moho_abi::rights::WRITE),
                (g.fs_ep, moho_abi::rights::WRITE | moho_abi::rights::GRANT),
                // `WRITE` alone: we hold only `WRITE | GRANT` on this page, and a writable
                // mapping checks `WRITE`.
                (
                    login_page,
                    moho_abi::rights::WRITE | moho_abi::rights::GRANT,
                ),
                (login_ut, moho_abi::rights::ALL),
                (audit, moho_abi::rights::WRITE),
                (term_ep, moho_abi::rights::WRITE | moho_abi::rights::GRANT),
            ],
            maps: &[(
                LOGIN_CRED_VA,
                verify_page,
                moho_abi::address_space::MAP_READ_WRITE,
            )],
            // No slot cost: `fill_and_map` holds one frame capability at a time.
            blobs: &[
                (login_contract::CARETAKER_ELF_VA, p.care_blob),
                (login_contract::PROGRAM_MEASUREMENTS_VA, table.as_bytes()),
                (login_contract::USER_TIMETABLE_KEEPER_ELF_VA, p.keeper_blob),
                (login_contract::TIMETABLE_ELF_VA, p.timetable_blob),
            ],
            stack_pages: LOGIN_STACK_PAGES,
            ..ChildEndowment::new(Retention::Nothing)
        },
    ));
    place_login_capabilities(w, login_child.tcb, run_unvouched);
    must_ok(start_child(
        login_child,
        p.care_blob.len() as u64,
        table.len() as u64,
        login_contract::schedule_lengths(p.keeper_blob.len() as u64, p.timetable_blob.len() as u64),
    ));
    capability_delete(login_page);
    capability_delete(login_request);
    capability_delete(login_result);
    capability_delete(verify);
    capability_delete(verify_page);
    capability_delete(login_ut);
    capability_delete(audit);
}

/// Build and start `login_audit_receiver`; returns the endpoint `login` sends its audit on.
#[inline(never)]
fn start_login_audit(ut: u64, p: &LoginPrograms) -> u64 {
    let audit = must(retype_into_kernel_object_from(
        ut,
        moho_abi::object_type::RENDEZVOUS,
    ));
    let audit_program = p.audit_elf.as_ref().expect("have_login_stack checked this");
    let audit_child = must(build_child(
        ut,
        ut,
        audit_program,
        &ChildEndowment {
            capabilities: &[(audit, moho_abi::rights::READ)],
            stack_pages: CHILD_STACK_PAGES,
            ..ChildEndowment::new(Retention::Nothing)
        },
    ));
    must_ok(start_child(audit_child, 0, 0, 0));
    audit
}

/// Place the run-unvouched endpoint (`WRITE | GRANT`, which `login` narrows to `WRITE` for each
/// session, §219 gate D2) and the durable window's page in `login`, after its build and before it
/// starts. After the build because the build is the table's peak and both outlive it.
#[inline(never)]
fn place_login_capabilities(w: &Wiring, login_tcb: u64, run_unvouched: &mut Option<u64>) {
    let (g, ut) = (w.g, w.ut);
    let d2 = *run_unvouched.get_or_insert_with(|| {
        must(retype_into_kernel_object_from(
            ut,
            moho_abi::object_type::RENDEZVOUS,
        ))
    });
    must_ok(place_at(
        login_tcb,
        d2,
        moho_abi::rights::WRITE | moho_abi::rights::GRANT,
        spawn_protocol::RUN_UNVOUCHED_SLOT,
    ));
    // The durable sessions' own window, apart from window 0; [`Windows`] never hands it to a job.
    let durable_page = must(window_page(g.fs_page, login_contract::DURABLE_WINDOW).ok_or(()));
    must_ok(place_at(
        login_tcb,
        durable_page,
        moho_abi::rights::WRITE | moho_abi::rights::GRANT,
        login_contract::DURABLE_WINDOW_SLOT,
    ));
    capability_delete(durable_page);
}

/// Place the run-unvouched endpoint in the shell (`WRITE` alone), carve the progenitor's two
/// bounded budgets and the remainder pool, give the root away and prove it is gone, aloud. Returns
/// the endpoint, the two budgets and the pool. The shell's placement is what makes the boot
/// prompt the owner's console (§221 (the boot prompt is the owner's console)), and deleting it
/// makes the prompt refuse every unvouched image. See
/// `nifeos/record:notes/system-initializer/the-boot-order.md`, "The giveaway".
///
/// # BUGS
///
/// - The prompt holds it with no login, which §221's 2026-10-06 amendment rules out (milestone
///   806).
/// - "Nothing stranded" counts only the pages above the root's watermark. A page freed below it,
///   in a hole the LIFO return of §16 (object revocation: reclaim the objects a process built)
///   cannot reach, is lost with the root and not counted.
#[inline(never)]
pub(super) fn give_away_budget(
    w: &Wiring,
    shell_tcb: u64,
    run_unvouched: Option<u64>,
    console_arena: u64,
    shell_ledger: Option<LedgerSource>,
) -> (Kept, OutputWindow) {
    let ut = w.ut;
    let run_unvouched = run_unvouched.unwrap_or_else(|| {
        must(retype_into_kernel_object_from(
            ut,
            moho_abi::object_type::RENDEZVOUS,
        ))
    });
    must_ok(place_at(
        shell_tcb,
        run_unvouched,
        moho_abi::rights::WRITE,
        spawn_protocol::RUN_UNVOUCHED_SLOT,
    ));

    // Our own budget apart from the rest, so its watermark moves for page tables only: the LIFO
    // return of §16 (object revocation: reclaim the objects a process built).
    let own_ut = must(memory_region_split(ut, PROGENITOR_RESERVED_PAGES));
    let table_generations = must(memory_region_split(ut, TABLE_GENERATIONS_PAGES));
    // Given up with `UNMAP` before the shell starts: `PageFrame::REVOKE` would take it from the
    // shell too.
    let Some(window) = OutputWindow::map(w.term, ut) else {
        fail()
    };
    // Last, so it is everything the root has left but its growth margin: user space is not
    // limited to a fixed share of the memory it is given, and loses none of it (ruled 2026-12-12
    // UTC, the margin provisionally).
    // Every figure about the root is read once, before the split: the processes built in it
    // are already running and may commit a log page from it at any moment after.
    let root_pages = usage(ut, moho_abi::usage::SIZE_PAGES);
    let left = root_pages - usage(ut, moho_abi::usage::COMMITTED);
    let Ok(remainder_pool) = split_remainder_pool(ut, left) else {
        // The root has fewer pages left than the processes built in it may still map into. The
        // halt is the whole report: `start_keystroke_sources` deleted both UARTs, so
        // `refusal_console::say` has no console to reach, and no test produces a sentence here.
        // `script/swish-check` fails a boot that stops on this line rather than passing it.
        fail()
    };
    // What the root had left beyond its margin and the pool does not hold: zero unless the
    // kernel made the pool smaller than the split asked for.
    let pool_pages = remainder_pool.map_or(0, |pool| usage(pool, moho_abi::usage::SIZE_PAGES));
    let stranded = left - ROOT_GROWTH_MARGIN_PAGES as i64 - pool_pages;
    capability_delete(ut);

    // `NoSuchSlot` (-1), not `NotPermitted` (-3): gone, not narrowed. `script/swish-check` reads
    // the sentence.
    let frame = retype_into_page_frame(ut);
    let object = retype_into_kernel_object(ut, moho_abi::object_type::THREAD_CONTROL_BLOCK);
    window.announce(if frame == -1 && object == -1 {
        b"progenitor: construction budget dropped; retype answers NoSuchSlot\n"
    } else {
        b"progenitor: construction budget NOT dropped; it can still build\n"
    });
    announce_remainder_pool(&window, root_pages, pool_pages, stranded);
    let kept = Kept {
        run_unvouched,
        own_ut,
        table_generations,
        console_arena,
        remainder_pool,
        shell_ledger,
    };
    (kept, window)
}

/// `record` of `region`'s usage, or -1 when the kernel refuses to say.
fn usage(region: u64, record: u64) -> i64 {
    user_mode_runtime::memory_region_usage(region, record)
}

/// **The remainder pool**: what `root` has `left` after every split above, less
/// [`ROOT_GROWTH_MARGIN_PAGES`], split off whole so the spawn service holds it when the root is
/// deleted. `Ok(None)` when the root has exactly its margin left; `Err` with the pages it has left
/// when that is less than the margin, which the processes built in the root could then not be sure
/// of mapping into (`program_table::root_growth`). `give_away_budget` halts the boot on an `Err`.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
fn split_remainder_pool(root: u64, left: i64) -> Result<Option<u64>, i64> {
    let pool = left - ROOT_GROWTH_MARGIN_PAGES as i64;
    if pool < 0 {
        return Err(left);
    }
    Ok((pool > 0).then(|| must(memory_region_split(root, pool as u64))))
}

/// Say how large the root was, how much of it the remainder pool holds, the growth margin it
/// kept, and that none of it was stranded. `script/swish-check` reads the sentence; a root with pages that no region holds says
/// how many instead.
fn announce_remainder_pool(window: &OutputWindow, root_pages: i64, pool_pages: i64, stranded: i64) {
    fn put(line: &mut [u8; SENTENCE], at: &mut usize, bytes: &[u8]) {
        line[*at..*at + bytes.len()].copy_from_slice(bytes);
        *at += bytes.len();
    }
    fn number(line: &mut [u8; SENTENCE], at: &mut usize, value: i64) {
        *at += render_decimal(value.max(0) as u64, &mut line[*at..]);
    }
    let mut line = [0u8; SENTENCE];
    let mut at = 0;
    put(&mut line, &mut at, b"progenitor: root region ");
    number(&mut line, &mut at, root_pages);
    put(&mut line, &mut at, b" pages, remainder pool ");
    number(&mut line, &mut at, pool_pages);
    put(&mut line, &mut at, b" pages held, growth margin ");
    number(&mut line, &mut at, ROOT_GROWTH_MARGIN_PAGES as i64);
    if stranded == 0 {
        put(&mut line, &mut at, b" pages kept; nothing stranded\n");
    } else {
        put(&mut line, &mut at, b" pages kept; ");
        number(&mut line, &mut at, stranded);
        put(&mut line, &mut at, b" pages STRANDED\n");
    }
    window.announce(&line[..at]);
}

/// **Check the boot ceiling table against the pool, and keep the ledger.** The pool is the
/// remainder pool plus the console's budget, which is the console session's arena
/// (`shell_budget_pages`): the check asks whether a graphical session fits in the remainder pool
/// beside the console. Says the ceilings on `window` and returns the ledger for the spawn service;
/// when their sum exceeds the pool, says so on `window` and halts. It does not use
/// [`refusal_console::say`]: `start_keystroke_sources` has deleted the UARTs by now, so that
/// would be silent here.
#[inline(never)]
pub(super) fn check_ceilings(
    window: &OutputWindow,
    shell_budget_pages: u64,
    screen: &GraphicalTerminalCapabilities,
    remainder_pool: Option<u64>,
) -> SessionLedger {
    fn put(line: &mut [u8; SENTENCE], at: &mut usize, bytes: &[u8]) {
        line[*at..*at + bytes.len()].copy_from_slice(bytes);
        *at += bytes.len();
    }
    fn number(line: &mut [u8; SENTENCE], at: &mut usize, value: u64) {
        *at += render_decimal(value, &mut line[*at..]);
    }
    // The condition `launch_graphical_terminal` builds a session on.
    let graphical = screen.gpu.is_some() && screen.session_ends.is_some();
    let pool_pages = remainder_pool.map_or(0, |pool| {
        usage(pool, moho_abi::usage::SIZE_PAGES).max(0) as u64
    });
    let pool = shell_budget_pages.saturating_add(pool_pages);
    let ledger = match resolve(&ROOT_CEILINGS, shell_budget_pages, graphical, pool) {
        Ok(ledger) => ledger,
        Err(OverPool { ceilings, pool }) => {
            let mut line = [0u8; SENTENCE];
            let mut at = 0;
            put(
                &mut line,
                &mut at,
                b"progenitor: the session ceilings add up to ",
            );
            number(&mut line, &mut at, ceilings);
            put(&mut line, &mut at, b" pages, more than the ");
            number(&mut line, &mut at, pool);
            put(
                &mut line,
                &mut at,
                b"-page pool; halting rather than promise memory the machine does not have.\n",
            );
            window.announce(&line[..at]);
            fail()
        }
    };
    let mut line = [0u8; SENTENCE];
    let mut at = 0;
    put(
        &mut line,
        &mut at,
        b"progenitor: session ceilings: console ",
    );
    number(
        &mut line,
        &mut at,
        ledger.ceiling(RootSession::Console).unwrap_or(0),
    );
    put(&mut line, &mut at, b" pages");
    if let Some(pages) = ledger.ceiling(RootSession::GraphicalTerminal) {
        put(&mut line, &mut at, b", graphical terminal ");
        number(&mut line, &mut at, pages);
        put(&mut line, &mut at, b" pages");
    }
    put(&mut line, &mut at, b", of a ");
    number(&mut line, &mut at, pool);
    put(&mut line, &mut at, b"-page pool\n");
    window.announce(&line[..at]);
    ledger
}

/// The size of `region` in pages, 0 when the kernel refuses to say.
pub(super) fn size_in_pages(region: u64) -> u64 {
    usage(region, moho_abi::usage::SIZE_PAGES).max(0) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **The margin is the boundary.** A root with exactly the margin left keeps it and splits no
    /// pool; one page less is the `Err` that halts the boot before a shell can start under a root
    /// too small for the processes built in it. No boot in the suite reaches the halt, so this
    /// holds the threshold where the boot code cannot.
    #[test]
    fn a_root_short_of_its_margin_is_refused() {
        let margin = ROOT_GROWTH_MARGIN_PAGES as i64;
        assert_eq!(split_remainder_pool(0, margin), Ok(None));
        assert_eq!(split_remainder_pool(0, margin - 1), Err(margin - 1));
    }
}
