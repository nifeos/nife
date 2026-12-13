//! The boot sequence: `boot`, which builds the interactive system in numbered steps and then
//! becomes its spawn service, and its last steps (what it says before the prompt, and the
//! undertaker). The building steps and the password helpers are in `boot_steps`. See
//! `nifeos/record:notes/trusted-init/interactive-boot.md`, "What the boot keeps, and what it says before the
//! prompt".
//!
//! Name: provisional (milestone 843's lane, 2026-10-11 UTC).

use super::boot_steps::*;
use super::*;

/// **Build the interactive system and become its spawn service.** Never returns: the last thing it
/// does is park in `RECEIVE` on the shell's spawn channel for the life of the boot.
///
/// `initial_ramdisk_len` is the archive length the kernel passed at entry; `fs_rights` is the
/// `moho_abi::file_system::directory` rights the file-service endpoint carries, and 0 means this
/// boot attached no disk (so `fs_ep` and `fs_page` are empty). `uart_shape` is the console UART's
/// register shape as the kernel passed it (`moho_abi::uart`), handed on to the console and input
/// drivers. `mounted_tree`, when `Some` and its slots hold something, is the shell's second mounted
/// tree (see [`MountedTreeGrant`]); the real progenitor passes the disk tree's pair. And
/// `kernel_version` is the kernel's version pair from start word 3, laid out as
/// [`moho_abi::VERSION`] is, which the spawn service judges each image by.
///
/// # Examples
///
/// A progenitor's whole source, near enough: the endowment, with the devices its boot information
/// page names, is the complete authority of the system about to exist. A grant a boot lacks is an
/// empty slot that `boot` probes, and a device it lacks is one the page does not name; neither is a
/// failure. A page `boot` cannot read, or one naming no console UART, stops the boot in silence. The
/// real table is `components/src/progenitor.rs`'s; `no_run`, because it runs only at EL0. The
/// version pair is the low half of the fourth start word.
///
/// ```no_run
/// use system_initializer::{BootEndowment, boot};
///
/// fn init(uart_shape: u64, initial_ramdisk_len: u64, fs_rights: u64, kernel_version: u64) -> ! {
///     let endowment = BootEndowment {
///         untyped: 2, boot_information_page: 1, clock_page: 5, config_page: 6, fs_ep: 7,
///         fs_page: 8, disp_term_ep: 12, disp_term_page: 13, machine_page: 0,
///         kernel_ring: 24, kernel_ring_cursor: 25, kernel_ring_notification: 26,
///         usb_keyboard_attach: 27, own_space: 28, net_stack_ep: 29, net_stack_report: 30,
///         reboot: 31, base_digest_page: 34, self_test_page: 35,
///         self_test_random_number_generator: 36, self_test_screen: 40,
///         power_management_chip_route: 41,
///         for_test_roles: &[],
///     };
///     boot(&endowment, initial_ramdisk_len, fs_rights, uart_shape, None, kernel_version as u32)
/// }
/// ```
pub fn boot(
    grants: &BootEndowment,
    initial_ramdisk_len: u64,
    fs_rights: u64,
    uart_shape: u64,
    mounted_tree: Option<MountedTreeGrant>,
    kernel_version: u32,
) -> ! {
    // Mapping the page retypes no capability, so it cannot land in a slot the probes below read.
    let Some(devices) = Devices::read(
        grants.boot_information_page,
        grants.untyped,
        grants.own_space,
    ) else {
        fail()
    };
    let endowment = Endowed::probe(BootEndowment { ..*grants }, devices);
    let g = &endowment;
    // Probed before anything here allocates, because a slot the kernel left empty is one a later
    // retype may land in.
    let disk = GrantedDisk::probe(g, mounted_tree);
    let clock = GrantedClock::probe(g);
    let mounted_tree = mounted_tree.filter(|t| g.granted(t.ep) && g.granted(t.pool));
    let self_test_grants = SelfTestGrants::probe(g);
    let (fs, table) = open_archive(g, initial_ramdisk_len, uart_shape);
    let p = read_boot_programs(&fs, table);
    let spawnable = measure_spawnable(&fs, table);

    let ut = g.untyped;
    let devices = start_device_services(g, ut, &fs, table, p.ent_elf.as_ref(), p.net_elf.as_ref());

    // **The two components that have to exist before the progenitor can say anything.** The console writes
    // the UART and the line discipline is its only client, so a refusal of either has no route to a
    // person and this is the one case that stops in silence (see this module's BUGS). Everything
    // else is checked below, after they are running.
    let (Some(con_elf), Some(_), Some(ts_elf)) = (p.con_elf.elf, p.td_elf.elf, p.ts_elf.elf) else {
        fail()
    };
    // Vouched above, so these are the measured bytes.
    let td_bytes = fs.read("line_editor").unwrap_or(&[]);

    // `graphical_terminal_grants` ran in `start_device_services`: the devices' caps sit in their
    // kernel-granted slots until the shell's build places them, and nothing graphical is built here
    // on any boot (milestone 632 (graphics on demand)).
    let term = start_terminal_stack(
        g,
        ut,
        (devices.has_screen, uart_shape),
        &con_elf,
        p.log_elf.as_ref(),
        &ts_elf,
        td_bytes,
    );

    refuse_unvouched(ut, term, &p.in_elf, &p.sh_elf, &p.reaper_elf);
    // Past the refusal, so an absent component still traps the way it always has: a build that did
    // not pack the console's client is a broken build, not an attack, and it has never had a
    // message.
    let (Some(in_elf), Some(sh_elf), Some(reaper_elf)) =
        (p.in_elf.elf, p.sh_elf.elf, p.reaper_elf.elf)
    else {
        fail()
    };

    start_keystroke_sources(g, ut, &in_elf, term.ep, uart_shape);
    // The boot self-test's userspace half, before the shell: its verdict is printed with the
    // announcements below, ahead of the prompt.
    let self_test = run_self_test(g, ut, (&fs, table), self_test_grants, &devices.entropy);
    let chan = retype_spawn_channel(ut, devices.spawn_endpoint);
    // From here the file service is the tree's when the kernel granted the disk unmounted, and its
    // endpoint is the one this process made.
    let tree = start_tree(
        g,
        ut,
        (&fs, table),
        (chan.spawn_ep, disk, clock),
        term.console,
    );
    let fs_rights = if tree.refused { 0 } else { fs_rights };
    let endowment = g.with_file_endpoint(tree.file_endpoint.unwrap_or(g.fs_ep));
    let g = &endowment;

    let w = Wiring {
        g,
        ut,
        term,
        with_fs: fs_rights != 0,
        early: tree.early,
        kernel_version,
        serial_console_shape: uart_shape,
    };
    let term_sink = start_sink_adapter(&w, p.sink_elf.as_ref());
    let login = start_login_stack(&w, &p.login, table, devices.entropy.client);

    // 4. The shell, holding its own untyped budget so `run --mem N` grants from memory that is the
    // shell's. Its slots, the filesystem's and the clock's among them, are [`build_shell`]'s.
    let sh_budget = split_shell_budget(ut);
    // Read here because `build_shell` deletes the slot; the size is fixed, so it holds at the
    // session ceilings' check below.
    let budget_pages =
        user_mode_runtime::memory_region_usage(sh_budget, moho_abi::usage::SIZE_PAGES).max(0)
            as u64;
    // The condition `launch_graphical_terminal` builds a session on, read before `devices` moves.
    let graphical = devices.screen.gpu.is_some() && devices.screen.session_ends.is_some();
    // Meaningless without a first tree, whose page the second shares.
    let mounted_tree = mounted_tree.or(tree.disk_tree).filter(|_| w.with_fs);
    let (shell, sh_clock_slot) = build_shell(&w, &sh_elf, chan, sh_budget);
    finish_shell_endowment(g, shell.tcb, mounted_tree);

    // Free every boot cap the spawn service does not need, so the capability table has room to
    // build a supervised child. Only the input frame here: `term_ep` is still delegated below (the
    // sink adapter's `WRITE`, the announcements' `CALL`) and `term_out` stages the announcements.
    capability_delete(term.input);
    // The file service stays for the life of the boot: a caretaker must hold it to attenuate a
    // directory grant, and the shell's copy carries no `GRANT` (see the module's note).
    let fs = w.with_fs.then_some(Fs {
        ep: g.fs_ep,
        page: g.fs_page,
    });

    let (kept, window) = give_away_budget(&w, shell.tcb, login.run_unvouched);
    let session_ledger =
        check_session_ceilings(&w, &window, budget_pages, graphical, kept.remainder_pool);
    print_self_test(&window, &self_test);
    tree.refusals.announce(&window);
    announce_outcomes(&window, &w, &spawnable, p.fs_scoped, &devices.entropy);
    announce_login(window, &login);

    start_undertaker(kept.own_ut, &reaper_elf, chan);

    // Role 0 (the prompt), and `arg1` is the rights its directory capability carries; a shell told 0
    // holds no directory. `arg2` is the clock slot, which moves with whether this boot had a disk.
    must_ok(start_child(shell, 0, fs_rights, sh_clock_slot));

    spawn_service(
        spawn_channels(
            &w,
            chan,
            kept,
            session_ledger,
            devices,
            p.sink_elf.is_some().then_some(term_sink),
            (fs, mounted_tree),
            (p.catalog, p.index_sources),
        ),
        &spawnable,
        Caretakers {
            subtree: p.care_elf,
            nameset: p.set_elf,
        },
        // The session's discipline is built from the same supervisor and the same bytes the boot's
        // own was (`ts_elf`/`td_bytes` above), so a session's line editor is the boot's line editor,
        // measured once and built twice.
        SessionDiscipline {
            supervisor: ts_elf,
            discipline: td_bytes,
        },
        p.fs_scoped,
    )
}

/// **The shell's own region**, split from `ut`, the progenitor's untyped region. Called after every
/// other boot server is built, so the budget is sized from what they left; the pools the giveaway
/// keeps come off first ([`shell_budget_pages`]). Returns the new region's slot, and traps when the
/// split is refused, as every boot step does.
fn split_shell_budget(ut: u64) -> u64 {
    let free = user_mode_runtime::memory_region_usage(ut, moho_abi::usage::SIZE_PAGES)
        - user_mode_runtime::memory_region_usage(ut, moho_abi::usage::COMMITTED);
    must(memory_region_split(
        ut,
        shell_budget_pages(free.max(0) as u64),
    ))
}

/// Say what the boot decided, before the prompt: the measurement, how directory grants are
/// delivered, the entropy outcome carried forward as data, and the seed-instruction fact. The
/// network's lines come with its lease, from the spawn loop ([`announce_lease`]).
#[inline(never)]
fn announce_outcomes(
    window: &OutputWindow,
    w: &Wiring,
    spawnable: &Spawnable,
    fs_scoped: bool,
    entropy: &Entropy,
) {
    let refused = &spawnable.refused[..spawnable.refused_n];
    // What the measurement decided. `script/swish-check` reads this sentence, so a boot that
    // stopped measuring fails the gate instead of passing quietly.
    let mut buf = [0u8; SENTENCE];
    window.announce(if refused.is_empty() {
        b"progenitor: every program measured against the archive table\n"
    } else {
        sentence(
            &mut buf,
            b"progenitor: measurement refused",
            refused,
            b"; they cannot be spawned\n",
        )
    });
    // How directory grants are delivered (milestone 606 (a directory walk costs what it does on
    // Linux), rulings D and T1), said once for `script/swish-check`: a server whose measured bytes
    // carry the subtree-grants note gets bound badges, and every other boot keeps caretakers.
    if w.with_fs {
        window.announce(
            if fs_scoped {
                b"progenitor: the file server enforces subtree grants itself; directory grants get a bound badge\n"
            } else {
                b"progenitor: directory grants get a caretaker\n"
            },
        );
    }
    // The entropy service's outcome, decided early and said here, once the output page is mapped
    // (DECISIONS §120 (a QEMU-only virtio-rng stopgap for the interactive boot)).
    window.announce(match (entropy.ready, entropy.from_instruction) {
        (true, true) => {
            &b"progenitor: entropy service up; built on the CPU's seed instruction\n"[..]
        }
        (true, false) => {
            &b"progenitor: entropy service up; drew real bytes from a virtio-rng device\n"[..]
        }
        (false, _) => {
            &b"progenitor: no entropy service; nothing at the prompt can draw random bytes\n"[..]
        }
    });
    // The boot information page's one fact (milestone 1190 (the progenitor reads its devices
    // from a boot information page)), said for `script/swish-check`, which knows which CPUs have
    // the instruction.
    window.announce(
        match w.g.devices.seed_instruction {
            Some(boot_information_contract::seed_instruction::READ_RANDOM_SEED) => {
                &b"progenitor: the boot information page names the CPU's seed instruction, RDSEED\n"[..]
            }
            Some(boot_information_contract::seed_instruction::FRESHLY_SEEDED_RANDOM_NUMBER) => {
                &b"progenitor: the boot information page names the CPU's seed instruction, RNDRRS\n"[..]
            }
            Some(_) => &b"progenitor: the boot information page names a seed instruction this boot does not know\n"[..],
            None => &b"progenitor: the boot information page names no seed instruction\n"[..],
        },
    );
}

/// Say the login outcome, the last announcement, and give up the page they were staged through.
#[inline(never)]
fn announce_login(window: OutputWindow, login: &Login) {
    if login.ready {
        announce_login_credentials(&window, &login.password);
    }
    // `term_ep` stays and `term_out` does not: a `graphical_terminal` session with no virtio keyboard
    // takes keystrokes from the boot's line discipline, and only this process can grant that
    // endpoint (see the module's note).
    window.give_up();
}

/// Print the generated login credential, once, before the prompt.
#[inline(never)]
fn announce_login_credentials(window: &OutputWindow, login_password: &[u8; PASSWORD_HEX_LEN]) {
    // Printed once, before the prompt: this process's own copy was wiped once
    // `identity_provisioner` used it. The wording names the evidence, `IDP_RPT_OK`, and claims no
    // more; whether `login` survived is `script/swish-check`'s (see the module's note).
    fn push(buf: &mut [u8; SENTENCE], n: &mut usize, src: &[u8]) {
        for &b in src {
            if *n < SENTENCE {
                buf[*n] = b;
                *n += 1;
            }
        }
    }
    let mut buf = [0u8; SENTENCE];
    let mut n = 0usize;
    push(
        &mut buf,
        &mut n,
        b"progenitor: login credentials provisioned -- identity '",
    );
    push(&mut buf, &mut n, DEMO_IDENTITY);
    push(&mut buf, &mut n, b"' password '");
    push(&mut buf, &mut n, login_password);
    push(&mut buf, &mut n, b"' (shown once; use it now)\n");
    window.announce(&buf[..n]);
}

/// Step 6: build and start `job_undertaker` out of the progenitor's own budget.
#[inline(never)]
fn start_undertaker(own_ut: u64, reaper_elf: &static_elf::Elf<'static>, chan: SpawnChannel) {
    // 6. The undertaker, out of what is left of our own budget: `READ` on the supervision endpoint,
    // `WRITE` on the result endpoint, and `WRITE` on a copy of the spawn endpoint badged
    // `spawn_protocol::UNDERTAKER_BADGE` (see the module's note). Slot order is the contract with the
    // program, which names them `DEATHS` (0), `REPORT` (1) and `SPAWN` (2).
    let reaper_spawn = must(badged(chan.spawn_ep, spawn_protocol::UNDERTAKER_BADGE));
    let reaper = must(build_child(
        own_ut,
        own_ut,
        reaper_elf,
        &ChildEndowment {
            capabilities: &[
                (chan.deaths, moho_abi::rights::READ),
                (chan.result_ep, moho_abi::rights::WRITE),
                (reaper_spawn, moho_abi::rights::WRITE),
            ],
            stack_pages: CHILD_STACK_PAGES,
            ..ChildEndowment::new(Retention::Nothing)
        },
    ));
    capability_delete(reaper_spawn);
    must_ok(start_child(reaper, 0, 0, 0));
}

/// The channels and services the spawn service is handed: what every step above kept for it.
#[inline(never)]
fn spawn_channels(
    w: &Wiring,
    chan: SpawnChannel,
    kept: Kept,
    session_ledger: SessionLedger,
    devices: DeviceServices,
    term_sink: Option<u64>,
    (fs, mounted_tree): (Option<Fs>, Option<MountedTreeGrant>),
    (catalog, index_sources): (&'static str, &'static str),
) -> Channels {
    Channels {
        spawn_ep: chan.spawn_ep,
        result_ep: chan.result_ep,
        deaths: chan.deaths,
        own_ut: kept.own_ut,
        jobs_ut: kept.jobs_ut,
        table_generations: kept.table_generations,
        remainder_pool: kept.remainder_pool,
        session_ledger,
        clock_page: w.g.clock_page,
        config_page: w.g.config_page,
        // The terminal's sink, if this initial ramdisk carried an adapter to serve it. This is
        // what a declared second stream gets by default (DECISIONS §67 (a program's second
        // stream is a declaration)): the shell names a file with `2>` and otherwise the bytes
        // go straight to the screen, through a process that can do nothing else with them.
        term_sink,
        fs,
        // The second mounted tree's service and pool (milestone 834 (ioping on nife and Linux)), kept
        // for `fs`'s reason: a directory grant inside it is built from this copy.
        disk: mounted_tree.map(|t| Fs {
            ep: t.ep,
            page: t.pool,
        }),
        // The entropy service's client endpoint, kept so a program a person types can be endowed
        // randomness as `date` is a clock. `None` is not a boot failure.
        entropy: devices.entropy.client,
        // The network stack's client endpoint, if this boot built one.
        network: devices.network,
        // The resolver, if this boot built one, started when the lease names its server.
        resolver: devices.resolver,
        // The console's request endpoint, which the lease and the tree's reports are said on.
        console: w.term.console,
        // The reboot object, kept for the one program that declares it.
        reboot: w.g.granted(w.g.reboot).then_some(w.g.reboot),
        // The board's PMIC route, kept for the same program, on a board that has one.
        power_management_chip_route: w
            .g
            .granted(w.g.power_management_chip_route)
            .then_some(w.g.power_management_chip_route),
        catalogue: catalog,
        index_sources,
        run_unvouched: kept.run_unvouched,
        early: w.early,
        kernel_version: w.kernel_version,
        // The boot line discipline's endpoint, for a `graphical_terminal` session's UART arm; see
        // where `term_out` alone is deleted. Unused on every boot that builds no session.
        boot_terminal: w.term.ep,
        // The session's measured images and the boot's verdict on the devices. `held` is false on
        // every boot with no gpu, and a `graphical_terminal` request there is refused.
        screen: devices.screen,
    }
}
