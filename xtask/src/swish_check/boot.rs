//! **One leg, booted and typed at**: the per-architecture leg, and
//! `swish_check_boot`, which boots the system and types every script.
//!
//! Cut out of `swish_check.rs` unchanged by milestone 847 (the swish-check harness is split
//! along its seams).
//!
//! Name: provisional (milestone 847's lane, 2026-10-11 UTC; §280 (the swish-check harness
//! splits into submodules, with its script in one)).

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::*;

/// One architecture's leg of [`swish_check`]: `aarch64`, `riscv64` or `x86_64`. Returns true
/// when every boot of the leg passed.
///
/// The `x86_64` leg boots under OVMF from the UEFI image a customer boots, not through QEMU's PVH
/// loader (milestone 182 (x86_64's own interactive-boot entry point)), and builds its entropy
/// service on `RDSEED`, since `q35` has no mmio bus for a virtio-rng; the leg asserts the
/// progenitor said so. See nifeos/record:notes/swish-check-boot.md.
///
/// # BUGS
///
/// - Of the one-boot probes, only `--input-race` runs in a workflow (`script/ci-build`); the
///   restart, keyboard-boot, panic and lost-reschedule probes run only by hand, so CI does not see
///   them break.
///
/// Falsification: replayable `xtask/falsifications/swish_check.boot.swish_check_leg.patch`
pub(super) fn swish_check_leg(arch: &str) -> bool {
    // **Where the graphical launch rides** (2026-10-03 UTC, calef's ruling folding the
    // `swish-check-graphical` job in; milestone 632 (graphics on demand)). `graphical_terminal` is a
    // plain spawn the shell waits on, so the launches are the last lines a boot is typed. The first boot
    // therefore stays GPU-less, which is what lets its `graphical_terminal` line require the
    // refusal sentence on every ISA at no extra boot. The second boot (after the reboot) attaches a
    // gpu and no keyboard and launches at the end of its short script: the keystrokes are the
    // guest's UART, the configuration all three target boards have. A third, scriptless boot
    // attaches a gpu and a keyboard for the other arm. aarch64 and riscv64 only: x86_64 has no
    // virtio-gpu in its runner (`nifeos/record:design/roadmap/0632-*.md`'s BUGS has what it would take).
    let graphical = arch != "x86_64";
    // The panic probe halts the kernel, and the input-race and restart probes prove
    // themselves on the first boot, so none boots again.
    let one_boot = matches!(
        probe(),
        Probe::Panic
            | Probe::InputRace
            | Probe::FileServiceRestart
            | Probe::BlockDriverRestart
            | Probe::LingeringSession
            | Probe::GraphicalSessionReset
            | Probe::LostReschedule
            | Probe::WindowImage
    );
    if probe() == Probe::WindowImage {
        return window_image_boots(arch);
    }
    let first = match probe() {
        Probe::FileServiceRestart => FILE_SERVICE_RESTART_SCRIPT,
        Probe::BlockDriverRestart => BLOCK_DRIVER_RESTART_SCRIPT,
        Probe::LingeringSession | Probe::GraphicalSessionReset => SWISH_CHECK_KEYBOARD_BOOT,
        _ => &SWISH_CHECK_SCRIPT,
    };
    let first_graphics = matches!(
        probe(),
        Probe::LingeringSession | Probe::GraphicalSessionReset
    )
    .then_some(Keystrokes::Serial);
    // **Whether the boots leave an installed-programs table to read back.** A fresh file disk has
    // none, and only a typed `jig install` writes one. Every boot after the first types the full
    // scripts; a one-boot probe types only `first`, and the panic probe types nothing at all.
    let installed = !one_boot || (probe() != Probe::Panic && types_an_install(first));
    swish_check_boot(arch, first, true, first_graphics)
        && (one_boot
            || swish_check_boot(
                arch,
                &SWISH_CHECK_AFTER_REBOOT,
                false,
                graphical.then_some(Keystrokes::Serial),
            ))
        && (one_boot
            || !graphical
            || swish_check_boot(
                arch,
                SWISH_CHECK_KEYBOARD_BOOT,
                false,
                Some(Keystrokes::Device),
            ))
        && (one_boot || large_image_boots(arch))
        && (one_boot
            || USB_HUB_CHAINS
                .iter()
                .all(|&hubs| usb_keyboard_boot(arch, hubs)))
        && (one_boot || lease_boots(arch))
        && crate::disk_check::installed_table_after_run(arch, installed)
}

/// **Whether `script` types a `jig install`**, the only line that writes the installed-programs
/// table [`crate::disk_check::installed_table_after_run`] reads back.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/file-service-restart-probe-readback.
fn types_an_install(script: &[Line]) -> bool {
    script
        .iter()
        .any(|line| line.typed.starts_with("jig install "))
}

/// The last `chars` characters of `transcript`, which is what a failed boot prints: the end is
/// where it stopped.
pub(super) fn transcript_tail(transcript: &str, chars: usize) -> String {
    transcript
        .chars()
        .rev()
        .take(chars)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

/// **Poll `done` every 100 ms until it holds or `seconds` pass**, and say which. Every wait in this
/// file is one of these, because a boot that hangs is exactly the failure the gate is for, and a
/// gate that hangs with it reports nothing.
pub(super) fn wait_until(seconds: u64, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < deadline {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

/// A reader thread over the runner's stdout that keeps one transcript, with the line editor's
/// carriage returns dropped. The USB keyboard boot reads it whole; [`Console::read`] is the
/// swish-check boot's, which also takes the gauges out.
pub(super) fn read_console_plain(
    mut stdout: std::process::ChildStdout,
) -> (Arc<Mutex<String>>, std::thread::JoinHandle<()>) {
    let seen = Arc::new(Mutex::new(String::new()));
    let collector = Arc::clone(&seen);
    let reader = std::thread::spawn(move || {
        let mut buf = [0u8; 1024];
        let mut split = Vec::new();
        while let Ok(n) = stdout.read(&mut buf) {
            if n == 0 {
                return;
            }
            let text = whole_characters(&mut split, &buf[..n]).replace('\r', "");
            collector.lock().expect("transcript lock").push_str(&text);
        }
    });
    (seen, reader)
}

/// **The runner a leg boots under**, before the devices each boot adds: on `x86_64`, the UEFI
/// image under OVMF with `uefi_timeout_seconds` as its own bound and KVM when [`kvm_is_usable`]; on
/// the other two, the architecture's runner script against the kernel this leg built and its
/// initial ramdisk.
///
/// The runner directly rather than through `cargo run`, so the process this owns **is** QEMU (the
/// runner script `exec`s it). A `cargo run` in between would leave the emulator alive when the kill
/// lands on cargo, which is the leak CLAUDE.md's QEMU rule exists about.
pub(super) fn leg_runner(arch: &str, kvm: bool, uefi_timeout_seconds: u64) -> Command {
    let riscv64 = arch == "riscv64";
    if arch == "x86_64" {
        // OVMF, one core (the runner's default; the tour is where the second core is gated). The
        // runner bounds itself
        // with `qemu-bounded.sh`; the bound the caller passes is every wait it makes added up, so
        // it only ever fires on a leg that has already failed.
        let mut c = Command::new("helpers/qemu-uefi-x86_64.sh");
        c.arg(if composed() {
            crate::base_image::composed_directory(arch).join("esp")
        } else {
            esp_dir()
        });
        c.env("NIFE_UEFI_TIMEOUT", uefi_timeout_seconds.to_string());
        c.env_remove("NIFE_NVME");
        // A lost reschedule needs a second core to be owed one.
        if probe() == Probe::LostReschedule {
            c.env("NIFE_SMP", "2");
        }
        if kvm {
            c.env("NIFE_ACCEL", "kvm");
        }
        c
    } else {
        let target = if riscv64 { RISCV64_TARGET } else { TARGET };
        // **An NVMe disk, for the second mounted tree** (milestone 834 (ioping on nife and Linux)): the disk tree serves it
        // at `/disk`, and the after-reboot script times reads of it with `ioping`. Zeros, made
        // fresh for each boot. `x86_64` attaches none, because a blank NVMe disk there is offered
        // the install (`verdict::swish_check_omits` says so where the lines are left out).
        let nvme = crate::disk::swish_check_nvme_path();
        if let Err(e) = std::fs::write(&nvme, std::vec![0u8; crate::disk::SWISH_CHECK_NVME_BYTES]) {
            eprintln!("swish-check: could not write {nvme}: {e}");
        }
        let mut c = Command::new(if riscv64 {
            "helpers/qemu-runner-riscv64.sh"
        } else {
            RUNNER
        });
        if composed() {
            let dir = crate::base_image::composed_directory(arch);
            c.arg(dir.join("kernel"));
        } else {
            c.arg(format!("target/{target}/{}/kernel", profile_dir()));
        }
        c.env("NIFE_NVME", &nvme);
        c.env("NIFE_INITIAL_RAMDISK", leg_archive(arch));
        c
    }
}

/// **The archive a leg boots**: the one this tree packs for `arch`, or under `--composed` the one
/// `base-image` composed from packages. The x86_64 boot file embeds its archive; this is the copy
/// the disk's seed reads.
fn leg_archive(arch: &str) -> String {
    if composed() {
        return crate::base_image::composed_directory(arch)
            .join("initrd.img")
            .display()
            .to_string();
    }
    match arch {
        "aarch64" => initial_ramdisk_path(),
        "riscv64" => riscv64_initial_ramdisk_path(),
        _ => crate::archive::x86_initial_ramdisk_path(),
    }
}

/// **Whether `base-image` left a whole image for `arch` in `dir`**: the archive, then the file that
/// boots it (`esp/EFI/BOOT/BOOTX64.EFI` on x86_64, `kernel` elsewhere), written no earlier than the
/// archive. `Err` says which is missing or older.
fn composed_image_is_whole(arch: &str, dir: &std::path::Path) -> Result<(), String> {
    let archive = dir.join("initrd.img");
    let boots = if arch == "x86_64" {
        dir.join("esp/EFI/BOOT/BOOTX64.EFI")
    } else {
        dir.join("kernel")
    };
    let written = |path: &std::path::Path| {
        std::fs::metadata(path)
            .and_then(|m| m.modified())
            .map_err(|_| format!("no {}", path.display()))
    };
    let archive_written = written(&archive)?;
    if written(&boots)? < archive_written {
        return Err(format!(
            "{} is older than {}",
            boots.display(),
            archive.display()
        ));
    }
    let recipes = dir.join(crate::base_image::RECIPES);
    if !recipes.is_dir() {
        return Err(format!(
            "no {} (only a `--test` composition writes the recipe packages the seed reads)",
            recipes.display()
        ));
    }
    Ok(())
}

/// Whether the archive a leg boots carries an entry named `program`. False when the archive
/// cannot be read or parsed, which the seed then reports in its own words.
fn leg_archive_carries(arch: &str, program: &str) -> bool {
    std::fs::read(leg_archive(arch))
        .is_ok_and(|bytes| nifefs::Fs::parse(&bytes).is_ok_and(|fs| fs.read(program).is_some()))
}

/// **Stop a leg's runner and reap it.** SIGTERM rather than `kill()`'s SIGKILL on x86_64: that
/// runner is `qemu-bounded.sh`, which forwards TERM to QEMU (the other two runners `exec` the
/// emulator, so the kill is QEMU's).
pub(super) fn stop_runner(child: &mut std::process::Child, x86: bool) {
    if x86 {
        let _ = Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status();
    } else {
        let _ = child.kill();
    }
    let _ = child.wait();
}

/// **Whether the `x86_64` leg can run on the host's own cores**: an `x86_64` Linux host whose
/// `/dev/kvm` this process can open for writing, which is what QEMU's `-accel kvm` needs. Asked of
/// the device rather than of an environment variable, so a developer's exported `NIFE_ACCEL` cannot
/// change what this gate boots (`swish_check` clears it for that reason).
///
/// Only the `x86_64` leg asks: the other two stay on TCG so CI's arm64 runner puts their kernels in
/// front of a weakly ordered host, and the `x86_64` guest is TSO either way. Milestone 628 (the
/// x86_64 swish-check leg costs what the others do) measured what it buys; see
/// nifeos/record:notes/benchmarks/swish-check-x86-leg.md and nifeos/record:notes/swish-check-boot.md. The name is provisional.
pub(crate) fn kvm_is_usable() -> bool {
    cfg!(all(target_os = "linux", target_arch = "x86_64"))
        && std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/kvm")
            .is_ok()
}

/// **One boot of [`swish_check_leg`]**: build (when `fresh`), boot, type `script`, read the answers.
/// `fresh` is false for the second boot, which runs against the disk the first one left behind and
/// builds nothing, because what it proves is that the disk is the only thing carried across
/// (milestone 198 (a package manager) rung 3a: an installed package survives a reboot).
///
/// `graphics` attaches a virtio-gpu (and, for [`Keystrokes::Device`], a virtio keyboard) and, once
/// `script` is done and the prompt is back, types `graphical_terminal` and reads the screen
/// ([`launch_graphical_terminal`]). `None` attaches no gpu, which is what the refusal line needs.
///
/// Falsification: replayable `xtask/falsifications/swish_check.boot.swish_check_boot.patch`
pub(super) fn swish_check_boot(
    arch: &str,
    script: &[Line],
    fresh: bool,
    graphics: Option<Keystrokes>,
) -> bool {
    let x86 = arch == "x86_64";
    let Some(programs) = OptionalPrograms::find(arch, fresh, script) else {
        return false;
    };
    let leg = Leg {
        arch,
        x86,
        // KVM when this host can give it, and only to the x86_64 leg: see [`kvm_is_usable`].
        kvm: x86 && kvm_is_usable(),
        script,
        fresh,
        graphics,
        programs,
    };
    eprintln!();
    eprintln!(
        "--- swish-check ({arch}): boot {} and type at the prompt ---",
        if leg.kvm {
            "the UEFI image under OVMF, on KVM"
        } else if x86 {
            "the UEFI image under OVMF"
        } else {
            "the default kernel"
        }
    );
    // The leg's archive carries the test programs when its script types at `std_exerciser`, and
    // the packer then builds them from this tree rather than packing whatever is on disk.
    crate::archive::PACKS_TEST_PROGRAMS
        .store(leg.programs.std_built, std::sync::atomic::Ordering::Relaxed);
    if !build_leg(arch, fresh) {
        return false;
    }

    let gpu_sock = gpu_mon_socket(&format!("{arch}-swish-check"));
    let mut cmd = swish_check_runner(arch, leg.kvm, fresh, script.len(), graphics, &gpu_sock);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("swish-check: failed to start the runner: {e}");
            return false;
        }
    };
    let mut stdin = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    let (console, reader) = Console::read(stdout);

    // Everything below must reach the kill, so failures are recorded rather than returned.
    let mut failed: Vec<String> = Vec::new();
    if drive_the_prompt(&leg, &console, &mut stdin, &gpu_sock, &mut failed) == Driven::ProbeEnded {
        // Nothing else to read: the kernel is halted or stranded. Same kill as the end of this
        // function.
        stop_runner(&mut child, x86);
        let _ = reader.join();
        // A probe's transcript is its evidence (the panic, or the stall report and its dump), so it
        // prints on failure and under `NIFE_SHOW_TRANSCRIPT` as a leg's does.
        if !failed.is_empty() || std::env::var_os("NIFE_SHOW_TRANSCRIPT").is_some() {
            eprintln!("--- swish-check ({arch}) transcript ---");
            eprintln!("{}", console.seen.lock().expect("transcript lock"));
        }
        if !failed.is_empty() {
            eprintln!("--- swish-check ({arch}) probe FAILED ---");
            for f in &failed {
                eprintln!("  {f}");
            }
        }
        return failed.is_empty();
    }
    let whole = transcript_failures(&leg, &console, &mut failed);

    // **The reboot phase** (milestone 805 (`reboot` at the prompt); calef asked on #1783 whether
    // each swish-check could finish with the reboot, and it can). Last, on the first boot only, and
    // only once every scripted line passed, so a failure here is about the reboot and says so. The
    // checks above read a snapshot taken before it, so the second boot's lines cannot confuse them.
    if fresh && probe() == Probe::None && failed.is_empty() {
        match reboot_phase(arch, &mut stdin, &console.seen) {
            Ok(said) => eprintln!("{said}"),
            Err(why) => {
                eprintln!("--- swish-check ({arch}) reboot phase transcript ---");
                eprintln!("{}", console.seen.lock().expect("transcript lock"));
                failed.push(why);
            }
        }
    }

    stop_runner(&mut child, x86);
    let _ = reader.join();
    if graphics.is_some() {
        let _ = std::fs::remove_file(&gpu_sock);
    }

    if failed.is_empty() {
        report_leg_passed(&leg);
        return true;
    }
    eprintln!();
    eprintln!("--- swish-check ({arch}) transcript ---");
    eprintln!("{whole}");
    eprintln!("--- swish-check ({arch}) FAILED ---");
    for f in &failed {
        eprintln!("  {f}");
    }
    false
}

/// **One boot of a leg, as [`swish_check_boot`] was asked for it**: what it types, whether it is
/// the first, which keystrokes the graphical launch takes, and what this checkout built.
struct Leg<'s> {
    arch: &'s str,
    x86: bool,
    kvm: bool,
    script: &'s [Line],
    fresh: bool,
    graphics: Option<Keystrokes>,
    programs: OptionalPrograms,
}

impl Leg<'_> {
    /// Whether this boot leaves `line` out ([`OptionalPrograms::skips`]).
    fn skips(&self, line: &str) -> bool {
        self.programs.skips(self.arch, line)
    }
}

/// How [`drive_the_prompt`] left the boot: typed at as far as it would go, or ended by the panic
/// or lost-reschedule probe, after which there is nothing more to read.
#[derive(PartialEq, Eq)]
enum Driven {
    Typed,
    ProbeEnded,
}

/// **Everything a boot is typed at**: the banner, the progenitor's claims, the script and its line
/// times, and the graphical launch where the leg has one. Failures go to `failed`.
fn drive_the_prompt(
    leg: &Leg,
    console: &Console,
    stdin: &mut std::process::ChildStdin,
    gpu_sock: &str,
    failed: &mut Vec<String>,
) -> Driven {
    let (arch, x86) = (leg.arch, leg.x86);
    // **The lost-reschedule probe waits for the report and types nothing**: the thread it strands
    // may be one the banner needs, so it does not wait for the banner either.
    if probe() == Probe::LostReschedule {
        lost_reschedule_verdict(arch, console, failed);
        return Driven::ProbeEnded;
    }
    // The banner is the first claim: the progenitor built the console, the line editor, the input driver and
    // the shell, and gave the shell every capability it needs to say hello. A boot that dies in any
    // of that prints nothing, which is the symptom all three of this milestone's bugs shared.
    if !console.wait_after(0, &crate::install::SHELL_BANNER, SWISH_CHECK_BOOT_SECONDS) {
        failed.push(format!(
            "no prompt banner within {SWISH_CHECK_BOOT_SECONDS}s: the boot never reached a \
             shell"
        ));
        return Driven::Typed;
    }
    // **A boot with a network says so when its lease comes** (milestone 1180 (the boot takes its
    // DHCP lease when it comes)), which can be after the prompt: wait for it before typing, so the
    // lines do not land inside a line being typed, and before the claims, which read it. The
    // keyboard boot has no NIC; x86_64's runner always attaches its `e1000e`. The resolver's
    // sentence is the lease's second line, sent apart from the first, and both of its forms
    // contain "name resolver".
    if (x86 || leg.graphics != Some(Keystrokes::Device))
        && !(console.wait_after(0, LEASE_LINE, SWISH_CHECK_BOOT_SECONDS)
            && console.wait_after(0, "name resolver", SWISH_CHECK_BOOT_SECONDS))
    {
        failed.push(format!(
            "no `{LEASE_LINE}` and resolver sentence within {SWISH_CHECK_BOOT_SECONDS}s of the \
             banner: the boot's network stack never reported a lease"
        ));
    }
    // **The supervision tree reports from its first moment** (milestone 811 (the boot services
    // leave the kernel)): `root_supervisor` sends its drop once it is built, and the spawn loop
    // says it, which can be after the prompt. Waited for here for the lease's reason; its claim is
    // among the others.
    if !console.wait_after(0, TREE_LINE, SWISH_CHECK_BOOT_SECONDS) {
        failed.push(format!(
            "no `{TREE_LINE}` within {SWISH_CHECK_BOOT_SECONDS}s of the banner: the boot's \
             supervision tree never reported"
        ));
    }
    failed.extend(boot_claim_failures((arch, x86), &|| {
        after_hand_over(&transcript_now(&console.seen))
    }));
    // **How long each line took**, typed to prompt-back, so every run reports its own margin
    // against the per-line bound rather than leaving it to be guessed after a red one.
    let line_seconds = if x86 && !leg.kvm {
        SWISH_CHECK_X86_LINE_SECONDS
    } else {
        SWISH_CHECK_LINE_SECONDS
    };
    // **The panic probe types nothing**: the kernel panics on its own once the log service has
    // drained thirty flood lines, and what is checked is that the panic reached the UART
    // with a drainer attached (§175's escape), and that the flood lines did too.
    if probe() == Probe::Panic {
        panic_probe_verdict(arch, console, failed);
        return Driven::ProbeEnded;
    }
    let took = type_script(leg, line_seconds, console, stdin, failed);
    // Each line's time into the job's record too (milestone 808 (every gate accounts for its
    // time)), so the daily record can read `swish-check` by line without a log scrape.
    crate::time_record::items(
        &format!(
            "{}{}",
            crate::time_record::leg(arch),
            if leg.kvm { " kvm" } else { "" }
        ),
        if leg.fresh {
            "first boot"
        } else {
            "second boot"
        },
        "line",
        &took,
    );
    report_line_times(arch, leg.kvm, line_seconds, took, failed);
    // The boot ends inside a session (the shell waits on it), so the launches are the last thing
    // typed.
    if failed.is_empty()
        && probe() != Probe::Panic
        && let Some(keystrokes) = leg.graphics
    {
        match launch_graphical_terminal(arch, keystrokes, stdin, &console.seen, gpu_sock) {
            Ok(said) => eprintln!("{said}"),
            Err(why) => failed.push(why),
        }
    }
    Driven::Typed
}

/// **Every check that reads the finished transcript**: each line's answer, `rg`'s walk, a killed
/// thread, both gauges, the job pool and the flood probe. Failures go to `failed`; what comes back
/// is the whole raw transcript, for a failure to print.
fn transcript_failures(leg: &Leg, console: &Console, failed: &mut Vec<String>) -> String {
    let arch = leg.arch;
    let whole = console.raw.lock().expect("transcript lock").clone();
    let filtered = without_redraws(
        &console.seen.lock().expect("transcript lock"),
        &console.gauges.lock().expect("gauge lock"),
    );
    let transcript = after_hand_over(&filtered);
    // The transcript is printed on failure, because that is when somebody needs it. This
    // prints it on success too, and it exists because the notes in this tree quote real prompt
    // sessions: `NIFE_SHOW_TRANSCRIPT=1 script/swish-check --arch aarch64` is where the EXAMPLES
    // in nifeos/record:notes/swish-language.md and notes/pipes.md come from, rather than from somebody retyping
    // what they remember the shell saying.
    if std::env::var_os("NIFE_SHOW_TRANSCRIPT").is_some() {
        eprintln!("--- swish-check ({arch}) transcript ---");
        eprintln!("{whole}");
    }
    if failed.is_empty() {
        failed.extend(answer_failures(leg.script, &transcript, &|l| leg.skips(l)));
    }
    if failed.is_empty()
        && leg.script.iter().any(|l| l.typed == RG_WALK_LINE)
        && leg.programs.rg_built
        && !leg.skips(RG_WALK_LINE)
    {
        failed.extend(rg_walk_failure(arch, &transcript));
    }
    // Under a restart probe a kernel-reported kill is the point; what is checked instead is that
    // the tree saw it and rebuilt the program.
    failed.extend(match probe() {
        Probe::FileServiceRestart => restart_failure(&transcript, CRASHING_LINE),
        Probe::BlockDriverRestart => restart_failure(&transcript, DRIVER_CRASHING_LINE),
        _ => kernel_fault_failure(&transcript),
    });
    failed.extend(resolver_refusal_failure(&transcript));
    let raw_transcript = console.raw.lock().expect("transcript lock").clone();
    // The detached control has the kernel write the UART itself throughout, so its gauges splice.
    if probe() != Probe::FloodDetached {
        failed.extend(gauge_failures(&raw_transcript));
    }
    failed.extend(disk_grant_failure(&raw_transcript, arch, leg.fresh));
    failed.extend(display_grant_failure(&raw_transcript));
    failed.extend(self_test_disk_failure(&raw_transcript, arch));
    failed.extend(carve_refusal_failure(&raw_transcript, arch, leg.fresh));
    failed.extend(slot_gauge_failure(arch, &after_hand_over(&raw_transcript)));
    failed.extend(stack_gauge_failures(arch, &console.gauges, &filtered));
    failed.extend(job_pool_failure(&filtered));
    failed.extend(held_cycles_failure(&filtered));
    failed.extend(child_cycles_slot_failure(&console.gauges, &filtered));
    failed.extend(flood_failure(arch, &console.raw));
    whole
}

/// **Which of the leg's optional programs this checkout built**, and so which script lines a boot
/// types and which it skips, saying so.
struct OptionalPrograms {
    std_built: bool,
    rg_built: bool,
    basalt: bool,
}

impl OptionalPrograms {
    /// Look for each program's image, and say on the first boot what is skipped and why. `None`
    /// when the leg must refuse instead: CI is missing one it always builds and `script` types.
    fn find(arch: &str, fresh: bool, script: &[Line]) -> Option<Self> {
        // **`std_exerciser` is in this boot's archive only if it was built** (milestone 595
        // (the shell runs a `std` program, and `rg pattern` works at the prompt)): `cargo xtask std-exerciser` compiles it against this worktree's patched std farm, which
        // `script/test` runs and a bare `script/swish-check` does not. Without it the progenitor has no
        // image and the line would answer "could not spawn", which is a fact about this checkout rather
        // than the boot, so the line is skipped and says why. **Not in CI**, where `test` always builds
        // it first: a missing image there means the build broke, and skipping would hide exactly that.
        //
        // A composed image (`--composed`) carries it only if its `fixtures` package did, so there
        // the archive the leg boots is what is asked, not the farm's build directory.
        let std_built = if composed() {
            leg_archive_carries(arch, "std_exerciser")
        } else {
            crate::farm::std_exerciser_elf(&format!("{arch}-unknown-nife")).exists()
        };
        // `jig` is not optional: every archive builds it for its own target and refuses to pack
        // without it (`packages/base-image.toml` lists it), so its lines are never skipped.
        // Said once per leg, on the first boot: the second boot types no `std` line.
        if fresh && !std_built {
            if std::env::var_os("CI").is_some() {
                let first = if composed() {
                    "the composed image's `fixtures` package carries it"
                } else {
                    "`test` builds it first"
                };
                eprintln!(
                    "swish-check ({arch}): no std_exerciser was built for this architecture, and in CI \
                     {first}; refusing to skip its line"
                );
                return None;
            }
            let builds = if composed() {
                format!(
                    "the composed image has none (`cargo xtask base-image {arch} --test` packs it)"
                )
            } else {
                "it is not built here (`cargo xtask std-exerciser` builds it; `script/test` runs that)"
                    .to_string()
            };
            eprintln!("swish-check ({arch}): skipping `std_exerciser`: {builds}");
        }
        // **`rg` and its package come from basalt** (milestone 810 (`ripgrep` is packaged in basalt
        // and installed with `jig`)): `cargo xtask basalt-fetch` fetches basalt's published package
        // by its pinned digest, writes the repository the test index host serves, and takes the
        // package's `rg` for the lines that run it by path. Every `swish-check` row of
        // `script/ci-build` runs it first, so in CI a missing one means the fetch broke and its
        // lines are refused rather than skipped, exactly as `std_exerciser`'s are: fatal risk 1's
        // claim rests on them. A local run without a network skips them and says so. None of
        // these lines reads an `rg` from the initial ramdisk: `/installed/rg` is seeded onto the
        // disk from the fetched file, and the bare `rg` is the one `jig install ripgrep` installs,
        // so the leg never asks the packer for basalt's programs (`archive::is_basalt_packed`).
        // A first boot whose script types none of them (the `--window-image` boot's one line)
        // neither refuses nor says what it skips: its row does not fetch from basalt.
        let rg_built = crate::basalt::ripgrep_elf(&format!("{arch}-unknown-nife")).exists();
        let basalt = crate::basalt::repository_index().exists();
        let types_basalt = script.iter().any(|l| Self::needs_basalt(l.typed));
        if fresh && types_basalt && !(rg_built && basalt) {
            if std::env::var_os("CI").is_some() {
                eprintln!(
                    "swish-check ({arch}): no `rg` or no repository from basalt for this \
                     architecture, and in CI `cargo xtask basalt-fetch` runs first; refusing to \
                     skip their lines"
                );
                return None;
            }
            eprintln!(
                "swish-check ({arch}): skipping `{}`'s lines and the lines that install from \
                 basalt: nothing was fetched from basalt here (`cargo xtask basalt-fetch` fetches \
                 it, as CI does)",
                crate::disk::INSTALLED_RIPGREP
            );
        }
        Some(Self {
            std_built,
            rg_built,
            basalt,
        })
    }

    /// Whether `line` is left out of this leg: omitted on this architecture, or needing a program
    /// that was not built.
    /// Whether `line` runs basalt's `rg` or installs from basalt's repository.
    ///
    /// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
    fn needs_basalt(line: &str) -> bool {
        crate::swish_check::script::FROM_BASALT.contains(&line)
            || line.contains(crate::disk::INSTALLED_RIPGREP)
            || [RG_WALK_CD, RG_WALK_PREVIEW, RG_WALK_LINE].contains(&line)
    }

    fn skips(&self, arch: &str, line: &str) -> bool {
        swish_check_omits(arch, line).is_some()
            || (crate::swish_check::script::FROM_BASALT.contains(&line) && !self.basalt)
            // The walk's two lines run in `/search`, so they go when its `cd` does.
            || ((line.contains(crate::disk::INSTALLED_RIPGREP)
                || [RG_WALK_CD, RG_WALK_PREVIEW, RG_WALK_LINE].contains(&line))
                && !self.rg_built)
            || ((line.starts_with("std_exerciser")
                // The line after `std_exerciser redirected > args.txt` reads the file it wrote, so
                // it goes with it; until 2026-10-03 it stayed and failed every local run that had
                // not built the exerciser ("no such name in this directory").
                || line == "wc < args.txt"
                || line.contains(crate::disk::INSTALLED_STD_ECHO)
                || line.contains(crate::disk::INSTALLED_STD_GREP)
                // `reach`'s package is built from the same workspace (milestone 892).
                || crate::swish_check::script::REACH_LINES.contains(&line))
                && !self.std_built)
    }
}

/// **Build what the first boot of a leg boots**, or nothing when `fresh` is false.
///
/// The same build the interactive boot takes, because a gate that builds something else is
/// gating something else. The FS server first (`user()` packs the initial ramdisk by reading the
/// ELF off disk), then the RedoxFS image, because the runner attaches the disk only when the
/// file is there and `<` and `>` need one.
fn build_leg(arch: &str, fresh: bool) -> bool {
    // Only the `--window-image` boot's disk carries the window image, and only it is the larger.
    let window_image = probe() == Probe::WindowImage;
    let disk_mebibytes = if window_image {
        crate::disk::WINDOW_IMAGE_DISK_MEBIBYTES
    } else {
        SWISH_CHECK_DISK_MEBIBYTES
    };
    let riscv64 = arch == "riscv64";
    let x86 = arch == "x86_64";
    let target = if riscv64 { RISCV64_TARGET } else { TARGET };
    if fresh && composed() {
        // **A composed image is not built here** (milestone 909 (basalt composes the bootable
        // image from its packages)): `base-image` composed and wrote it, kernel included. The
        // disk and its seed are the leg's, and built as for the tree's image; the FS server is
        // not, because the image carries the package's own. What boots must be what was seeded
        // from: a compose that failed after writing the archive leaves an older kernel or boot
        // file beside it, which is refused rather than booted.
        let archive = leg_archive(arch);
        if let Err(why) =
            composed_image_is_whole(arch, &crate::base_image::composed_directory(arch))
        {
            eprintln!(
                "swish-check ({arch}): --composed, and {why}; `cargo xtask base-image {arch} \
                 --test` writes it"
            );
            return false;
        }
        return mkdisk()
            && make_file_disk_of(disk_mebibytes)
            && crate::disk::seed_installed(
                arch,
                &archive,
                &crate::base_image::composed_directory(arch).join(crate::base_image::RECIPES),
                window_image,
            );
    }
    !fresh
        || if x86 {
        // `uefi_image` packs the archive, builds the kernel against it, and stages the loader;
        // the FS server has to exist first so the archive carries it.
        file_servers_build(X86_TARGET)
            && mkdisk()
            && make_file_disk_of(disk_mebibytes)
            && if probe_features().is_empty() {
                uefi_image()
            } else {
                uefi_image_with(Some(probe_features()))
            }
    } else if riscv64 {
        file_servers_build(RISCV64_TARGET) && mkdisk() && make_file_disk_of(disk_mebibytes) && has_initial_ramdisk_riscv64()
    } else {
        file_servers_build(TARGET) && make_file_disk_of(disk_mebibytes) && mkdisk() && user()
    } // After the archive build, whose packages it copies: a package the image's catalog
    // vouches for, a tampered copy, and an unvouched program, on the disk for the installer's
    // lines in the script (milestone 198 rung 3a).
    && crate::disk::seed_installed(
        arch,
        &leg_archive(arch),
        &crate::host::workspace_root().join("target/packages"),
        window_image,
    )
    && (x86
        || if probe_features().is_empty() {
            crate::cargo_profiled(&["build", "-p", "kernel", "--target", target])
        } else {
            crate::cargo_profiled(&[
                "build",
                "-p",
                "kernel",
                "--features",
                probe_features(),
                "--target",
                target,
            ])
        })
}

/// Whether this boot's filesystem disk is a PCI function behind the IOMMU, which the kernel grants
/// direct (milestone 1202 (direct transports for the other four virtio drivers)). Always on
/// x86_64 and aarch64, whose every disk is one (milestone 1203 (the aarch64 and riscv64 runners move virtio to PCI behind their IOMMU)). On riscv64 the first boot's is a
/// virtio-mmio transport, which is mediated, so a whole run boots both; the block-driver restart
/// probe has one boot and is about the direct one.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
fn disk_is_direct(arch: &str, fresh: bool) -> bool {
    probe() != Probe::DirectCarveRefused
        && (arch == "x86_64" || arch == "aarch64" || !fresh || probe() == Probe::BlockDriverRestart)
}

/// What the kernel prints when it grants the filesystem disk direct.
const DIRECT_DISK: &str = "fs disk: direct grant";

/// A failure line when the filesystem disk's grant is not the one [`disk_is_direct`] expects: a
/// silent fallback to the mediated path boots, and serves, and proves nothing.
fn disk_grant_failure(raw: &str, arch: &str, fresh: bool) -> Option<String> {
    let expected = disk_is_direct(arch, fresh);
    (raw.contains(DIRECT_DISK) != expected).then(|| {
        format!(
            "the filesystem disk was {}granted direct: {DIRECT_DISK:?} {}",
            if expected { "not " } else { "" },
            if expected {
                "is missing"
            } else {
                "was printed"
            },
        )
    })
}

/// What the kernel prints after a device's name when its direct grant could not be carved:
/// `kernel::user::progenitor_boot::CARVE_REFUSED`, kept in step by hand.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
const CARVE_REFUSED: &str = "its direct grant could not be carved, so it is granted mediated";

/// **A failure line when `--direct-carve-refused` did not show the fallback**: on a boot whose
/// filesystem disk is a PCI function (every x86_64 boot, and each boot after the first on the
/// other two, which also carry the gpu) no device said its carve was refused; or a device was
/// still granted direct; or a mediated grant found its interrupt line still held (the route the
/// refused grant made, not taken back). The boot's own lines then show the mediated drivers
/// working on their interrupts.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
fn carve_refusal_failure(raw: &str, arch: &str, fresh: bool) -> Option<String> {
    if probe() != Probe::DirectCarveRefused {
        return None;
    }
    if (arch == "x86_64" || !fresh) && !raw.contains(CARVE_REFUSED) {
        return Some(format!("no device fell back: {CARVE_REFUSED:?} is missing"));
    }
    if let Some(line) = raw
        .lines()
        .find(|l| l.trim_end().ends_with(": direct grant"))
    {
        return Some(format!(
            "a device was granted direct with every carve refused: {line:?}"
        ));
    }
    raw.lines()
        .find(|l| l.contains("REFUSED, the line already has a driver"))
        .map(|line| format!("a fallback found its interrupt line still held: {line:?}"))
}

/// What the kernel prints when it grants the display direct.
const DIRECT_DISPLAY: &str = "display: direct grant";

/// A failure line when a probe about the display's direct grant boots one granted mediated: its
/// reset assertion holds vacuously there, and a refused relaunch proves nothing about a reset.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
fn display_grant_failure(raw: &str) -> Option<String> {
    let about_the_display = matches!(
        probe(),
        Probe::GraphicalSessionReset | Probe::LingeringSession
    );
    (about_the_display && !raw.contains(DIRECT_DISPLAY))
        .then(|| format!("the display was not granted direct: {DIRECT_DISPLAY:?} is missing"))
}

/// The self-test's line for disk 0, up to its outcome.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/self-test-disk-direct.
const SELF_TEST_DISK: &str = "self-test       : block_device ";

/// **A failure line when the self-test's disk check did not pass, or passed on the wrong grant.**
/// Its verdict only reports, and `script/boot-check` boots no disk, so this is where a disk 0
/// driver that stopped reading is caught. On x86_64 and aarch64 (since milestone 1203 (the aarch64 and
/// riscv64 runners move virtio to PCI behind their IOMMU)) disk 0 is a virtio-pci function and is
/// granted direct; on riscv64 it is a virtio-mmio transport, which stays mediated (milestone 1202
/// (direct transports for the other four virtio drivers)). Under [`Probe::DirectCarveRefused`] its
/// carve is refused, and it must pass on the mediated grant it falls back to.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/self-test-disk-direct.
fn self_test_disk_failure(raw: &str, arch: &str) -> Option<String> {
    let Some(line) = raw.lines().find(|l| l.contains(SELF_TEST_DISK)) else {
        return Some("the self-test printed no line for its disk 0 check".to_string());
    };
    let passed = line.contains(&format!("{SELF_TEST_DISK}ok "));
    let direct = line.contains("(granted direct)");
    let expected = (arch == "x86_64" || arch == "aarch64") && probe() != Probe::DirectCarveRefused;
    (!passed || direct != expected).then(|| {
        format!("the self-test's disk 0 check did not pass on the grant expected: {line:?}")
    })
}

/// **The runner [`swish_check_boot`] starts**: [`leg_runner`], bounded on x86_64 by every wait
/// the boot makes for a script of `script_lines` lines, with the disk, the entropy device, and the
/// gpu, NIC and package source each boot's arm needs.
///
/// # BUGS
///
/// - The keyboard boot's NIC guard is inert; see nifeos/record:notes/swish-check-boot.md.
pub(super) fn swish_check_runner(
    arch: &str,
    kvm: bool,
    fresh: bool,
    script_lines: usize,
    graphics: Option<Keystrokes>,
    gpu_sock: &str,
) -> Command {
    let x86 = arch == "x86_64";
    let mut cmd = leg_runner(
        arch,
        kvm,
        SWISH_CHECK_BOOT_SECONDS * 2 + SWISH_CHECK_X86_LINE_SECONDS * (script_lines as u64 + 2),
    );
    // The RedoxFS disk, which `>`, `<`, `ls` and `rm` need; opt-in on the x86_64 runner, and its
    // header says why.
    if x86 {
        cmd.env("NIFE_UEFI_FILE_DISK", "1");
    }
    if arch == "riscv64" && disk_is_direct(arch, fresh) {
        cmd.env("NIFE_FILE_DISK_PCI", "1");
    }
    cmd.env("NIFE_DISK", disk_path());
    if LARGE_IMAGE_BOOT.load(std::sync::atomic::Ordering::Relaxed) {
        cmd.env("NIFE_MEMORY", LARGE_IMAGE_BOOT_MEMORY);
    }
    // **The first boot ends with `reboot`** (milestone 805, [`reboot_phase`]), so the x86_64 runners
    // must let a reset reset: they pass `-no-reboot` otherwise, so a triple fault exits rather than
    // loops. The phase is bounded and reads every line, so a loop costs a timeout here.
    if fresh {
        cmd.env("NIFE_ALLOW_REBOOT", "1");
    }
    // A virtio-rng device (DECISIONS §120 (a QEMU-only virtio-rng stopgap for the interactive boot)'s 2026-08-26 amendment: "grant the QEMU-only virtio-rng
    // stopgap"), unlike the GPU/keyboard/NVMe flags above `test()` sets: this is the interactive
    // boot itself, not the bench boot sharing its runner, so there is no icount-drift reason to
    // keep it test-leg only, and the whole point of the amendment is that this boot should have
    // one. `cmd.env`, not `test()`'s own `std::env::set_var`, because this function builds its own
    // `Command` directly (see `NIFE_INITIAL_RAMDISK`/`NIFE_DISK` just above) rather than spawning
    // through the global-env-inheriting path `test()` uses.
    cmd.env("NIFE_RNG", "1");
    // **The gpu, and the keyboard on the device arm** (milestone 632): read by
    // `helpers/qemu-runner-*.sh`. The boot ignores the devices and the shell holds their grants
    // until the launch line is typed. The monitor socket is what `screendump` reads.
    if graphics.is_some() {
        let _ = std::fs::remove_file(gpu_sock);
        cmd.env("NIFE_GPU", "1");
        cmd.env("NIFE_GPU_MON", gpu_sock);
        if graphics == Some(Keystrokes::Device) {
            cmd.env("NIFE_KEYBOARD", "1");
        }
    }
    // A NIC (milestone 590 (the booted system starts its network stack)) on the two legs whose runner can attach one: the
    // progenitor builds `net_stack` from it, and `network_echo_client` reaches the runners' echo
    // peer through that. The riscv64 runner attaches an mmio NIC and a PCIe one behind the IOMMU, and the
    // kernel grants the progenitor the mmio one; the aarch64 and `x86_64` boots go on the `e1000e`. The keyboard boot is meant to go without, but
    // this guard removes nothing: `host::cargo` sets `NIFE_NET=1` in this process and `cmd`
    // inherits it (nifeos/record:notes/capability-peak-trace.md, nifeos/record:notes/swish-check-boot.md).
    if !x86 && graphics != Some(Keystrokes::Device) {
        cmd.env("NIFE_NET", "1");
    }
    // **What the package source serves this leg** (milestone 198 rung 3a's fetch). The runner
    // starts `helpers/package-http-peer` once per connection, and it inherits this through QEMU;
    // `disk::stage_installed` filled the directory. Every leg, x86_64's included: its runner
    // attaches the `e1000e` and the peer whether or not `NIFE_NET` is set.
    if graphics != Some(Keystrokes::Device) {
        cmd.env(
            "NIFE_PACKAGE_SOURCE",
            crate::disk::package_source_dir(arch).display().to_string(),
        );
    }
    cmd.stdin(std::process::Stdio::piped());
    cmd.stdout(std::process::Stdio::piped());
    cmd
}

/// **What a swish-check boot's runner printed, three ways**, filled by the reader thread
/// [`Console::read`] starts.
///
/// A reader thread rather than blocking reads on the boot's own, because every wait needs a
/// deadline: a boot that hangs is exactly the failure this gate is for, and a gate that hangs
/// with it reports nothing.
///
/// Three views of one stream: `raw` is every byte, for the transcript a person reads; `seen` is
/// the same with the kernel's progenitor stack gauge and what background jobs say taken out, which
/// is what every check reads; `gauges` is what the first took out, and where. [`GaugeFilter`] and
/// [`BackgroundSpeechFilter`] say why.
pub(super) struct Console {
    pub(super) seen: Arc<Mutex<String>>,
    pub(super) raw: Arc<Mutex<String>>,
    gauges: Arc<Mutex<Vec<(usize, String)>>>,
    speech: Arc<Mutex<BackgroundSpeechFilter>>,
}

impl Console {
    /// Start the reader thread over `stdout`, and hand back the views it fills.
    pub(super) fn read(
        mut stdout: std::process::ChildStdout,
    ) -> (Self, std::thread::JoinHandle<()>) {
        let console = Self {
            seen: Arc::new(Mutex::new(String::new())),
            raw: Arc::new(Mutex::new(String::new())),
            gauges: Arc::new(Mutex::new(Vec::new())),
            speech: Arc::default(),
        };
        let speech = Arc::clone(&console.speech);
        let collector = Arc::clone(&console.seen);
        let raw_collector = Arc::clone(&console.raw);
        let gauge_collector = Arc::clone(&console.gauges);
        let reader = std::thread::spawn(move || {
            let mut filter = GaugeFilter::default();
            // A probe's flood lines come out first, by the same rule (whole lines only), so the
            // checks read what they would without the flood; a spliced one stays in and fails them.
            let mut flood = GaugeFilter::with_needles(&[FLOOD_NEEDLE], FLOOD_TEMPLATES);
            let mut flood_out = String::new();
            let mut flood_lines = Vec::new();
            let mut buf = [0u8; 1024];
            let mut split = Vec::new();
            while let Ok(n) = stdout.read(&mut buf) {
                if n == 0 {
                    return;
                }
                // The terminal's own carriage returns are the line editor's, not content. Dropped so
                // the checks below can be about what a person reads.
                let text = whole_characters(&mut split, &buf[..n]).replace('\r', "");
                raw_collector
                    .lock()
                    .expect("transcript lock")
                    .push_str(&text);
                // `seen` before `gauges`, both held, so no reader sees a gauge's offset past the text.
                let mut out = collector.lock().expect("transcript lock");
                let mut removed = gauge_collector.lock().expect("gauge lock");
                let text = if probe() == Probe::None {
                    text
                } else {
                    let before = flood_out.len();
                    flood.feed(&text, &mut flood_out, &mut flood_lines);
                    flood_out[before..].to_string()
                };
                let mut unspoken = String::new();
                speech
                    .lock()
                    .expect("speech lock")
                    .feed(&text, &mut unspoken);
                filter.feed(&unspoken, &mut out, &mut removed);
            }
        });
        (console, reader)
    }

    /// Poll for a needle **after `from`** with a deadline, `from` being how long the transcript was
    /// when the thing we are waiting for was asked for.
    ///
    /// The position matters because this gate deliberately types `wc < gate.txt` twice. A
    /// whole-transcript search finds the first one's echo instantly and the wait returns before the
    /// second line has been read at all, which then types the line after it into a prompt that has
    /// not appeared. That is exactly what the first version of this did.
    pub(super) fn wait_after(&self, from: usize, needle: &str, seconds: u64) -> bool {
        // `degauge`: a gauge spliced character-by-character into the very bytes being waited
        // for must not defeat an exact search the way it did in #1371 and #1420. See its doc.
        wait_until(seconds, || {
            degauge(&self.seen.lock().expect("transcript lock")[from..]).contains(needle)
        })
    }

    /// How long the transcript is now, for a later [`Console::wait_after`] to start from.
    pub(super) fn mark(&self) -> usize {
        self.seen.lock().expect("transcript lock").len()
    }

    /// **Wait for the prompt to come back before typing the next line**, and this is not politeness.
    /// The line editor echoes a character the moment it arrives, whether or not the shell has asked
    /// for a line yet, so typing ahead produces a transcript in which a command's echo appears
    /// *before* the `$ ` that should introduce it. The first version of this gate typed ahead and
    /// then failed to find its own echo, which is a bug in the gate rather than in the shell.
    ///
    /// A transcript ending in the bare prompt is the unambiguous "ready": the prompt is out and
    /// nothing has been echoed since.
    pub(super) fn wait_for_prompt(&self, seconds: u64) -> bool {
        wait_until(seconds, || {
            ends_at_a_prompt(&self.seen.lock().expect("transcript lock"))
        })
    }
}

/// **What the checks read, which starts at the hand-over**, less the self-test's deliberate
/// kills. The kernel's half of the self-test runs before the hand-over, and `x86_64`'s tour kills
/// two hand-built threads under supervision there; those are the kernel's fault path working,
/// printed before any process this gate is about exists, so the fault check and the "was the kernel
/// writing during the boot" test both start where the progenitor does. The cut is the same on all
/// three, at the line `kernel/src/boot.rs`'s `hand_over` prints. `boot_self_test` runs after it and
/// kills its subjects on purpose, so their reports come out by thread id
/// ([`without_deliberate_kills`]); every other kill stays.
pub(super) fn after_hand_over(t: &str) -> String {
    without_deliberate_kills(t.find(X86_HAND_OVER_START).map_or(t, |at| &t[at..]))
}

/// **What the progenitor says when `net_stack`'s lease comes** (milestone 1180): on a row of its
/// own above the prompt, whenever the lease comes.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/1180-lease-when-it-comes.
pub(super) const LEASE_LINE: &str = "progenitor: network stack up; DHCP leased ";

/// **How the spawn loop begins `root_supervisor`'s report of its own drop** (milestone 811 (the
/// boot services leave the kernel)), whichever way it went.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
pub(super) const TREE_LINE: &str = "supervision: root_supervisor ";

/// **The progenitor's claims about its own boot**, each read from `now()`, the transcript after
/// the hand-over as it stands when that claim is checked: one complaint per claim that did not
/// hold. All but the network's are in the transcript by the time the banner is, because the banner
/// comes from a shell the progenitor starts afterwards; [`drive_the_prompt`] waits for the lease's
/// first.
fn boot_claim_failures((arch, x86): (&str, bool), now: &dyn Fn() -> String) -> Vec<String> {
    let mut failed = Vec::new();
    // The progenitor's four claims about its own boot, each a positive sentence this gate requires
    // and the negative one it prints otherwise: it gave the construction budget away (milestone 22
    // (trusted init: verify it, and shrink what a broken one can do)), measured every program it
    // loaded (milestone 104 (the measurement continues past init)), delivers directory grants
    // through a bound badge (milestone 606 (a directory walk costs what it does on Linux)), and has
    // an entropy service from this machine's source (milestone 595 (the shell runs a `std` program,
    // and `rg pattern` works at the prompt); the instruction backend is milestone 162 (real hardware
    // entropy on x86_64 and aarch64: RDSEED and RNDRRS)). A missing marker means only a missing
    // marker; the complaint names the string, never a capability state.
    // Why each claim is shaped so: nifeos/record:notes/swish-check-boot.md.
    let claims: [(&str, &str, &str); 5] = [
        (
            "giving the construction budget away",
            "construction budget dropped; retype answers NoSuchSlot",
            "construction budget NOT dropped",
        ),
        // Every page of the root is in a region it kept, its growth margin or the remainder pool
        // (ruled 2026-12-12 UTC: user space loses no part of the memory it is given).
        (
            "keeping every page of its root",
            "pages kept; nothing stranded",
            "pages STRANDED",
        ),
        (
            "measuring the programs it loads",
            "every program measured against the archive table",
            "measurement refused",
        ),
        (
            "how it delivers a directory grant",
            "directory grants get a bound badge",
            "directory grants get a caretaker",
        ),
        (
            "its entropy source",
            if x86 {
                "entropy service up; built on the CPU's seed instruction"
            } else {
                "entropy service up; drew real bytes from a virtio-rng device"
            },
            "nothing at the prompt can draw random bytes",
        ),
    ];
    for (subject, positive, negative) in claims {
        failed.extend(boot_claim_complaint(&now(), subject, positive, negative));
    }
    // **And on the boot with more memory, user space gets more than the old fixed 63 MiB** (ruled
    // 2026-12-12 UTC: user space is not limited to a fixed share of memory). The kernel's line is
    // read, not the progenitor's: it is printed before any process writes the UART.
    if LARGE_IMAGE_BOOT.load(std::sync::atomic::Ordering::Relaxed) {
        failed.extend(progenitor_budget_complaint(&now()));
    }
    // **And the boot information page carries the seed-instruction fact** (milestone 1190 (the
    // progenitor reads its devices from a boot information page)): x86_64's default `-cpu max` has
    // `RDSEED`, riscv64 has no seed instruction, and aarch64's default `cortex-a72` has no
    // `FEAT_RNG` while `NIFE_CPU=max` does. Another `NIFE_CPU` model may have either, so it is
    // not asked.
    let seed = match (arch, std::env::var("NIFE_CPU").ok().as_deref()) {
        ("x86_64", None | Some("max")) => Some(("RDSEED", true)),
        ("aarch64", None | Some("cortex-a72")) => Some(("RNDRRS", false)),
        ("aarch64", Some("max")) => Some(("RNDRRS", true)),
        ("riscv64", _) => Some(("", false)),
        _ => None,
    };
    if let Some((instruction, present)) = seed {
        let named =
            format!("the boot information page names the CPU's seed instruction, {instruction}");
        let none = "the boot information page names no seed instruction";
        let (positive, negative) = if present {
            (named.as_str(), none)
        } else {
            (
                none,
                "the boot information page names the CPU's seed instruction",
            )
        };
        failed.extend(boot_claim_complaint(
            &now(),
            "the CPU's seed instruction",
            positive,
            negative,
        ));
    }
    // **And the supervision tree gave its construction budget away too** (milestone 811): the
    // progenitor built `root_supervisor`, which built its servers and dropped what built them.
    failed.extend(boot_claim_complaint(
        &now(),
        "the supervision tree giving its construction budget away",
        "root_supervisor dropped its construction budget; retype answers NoSuchSlot",
        "root_supervisor did NOT drop its construction budget",
    ));
    // **And a boot with a network starts a name resolver on it** (milestone 892 (a std
    // program at the prompt holds the network and a resolver)), asking the name server the
    // lease named, which under slirp is always its own 10.0.2.3. A boot with no NIC (the
    // keyboard boot) says neither sentence and is not asked.
    let now = now();
    if now.contains(LEASE_LINE)
        && let Some(complaint) = boot_claim_complaint(
            &now,
            "its name resolver",
            "name resolver up; asks 10.0.2.3, the lease's name server",
            "no name resolver",
        )
    {
        failed.push(complaint);
    }
    failed
}

/// **Type every line of `script` the leg does not skip**, each at a fresh prompt, and wait for its
/// echo; then wait for the last line's prompt. Returns each line typed with how long it took,
/// typed to prompt-back. Stops at the first line that fails, recording why.
fn type_script<'s>(
    leg: &Leg<'s>,
    line_seconds: u64,
    console: &Console,
    stdin: &mut std::process::ChildStdin,
    failed: &mut Vec<String>,
) -> Vec<(&'s str, Duration)> {
    let mut took: Vec<(&str, Duration)> = Vec::new();
    let mut previous: Option<(&str, Instant)> = None;
    for &Line {
        typed: line,
        echoed,
        asks,
        ..
    } in leg.script
    {
        if leg.skips(line) {
            continue;
        }
        // The wait for this prompt is the previous line's run, under that line's bound.
        let bound = previous.map_or(line_seconds, |(prev, _)| run_bound(prev, line_seconds));
        if !console.wait_for_prompt(bound) {
            failed.push(format!(
                "the prompt never came back to take `{line}`; the line before it did not finish"
            ));
            ask_what_it_waits_for(previous, console, stdin);
            break;
        }
        if let Some((prev, typed)) = previous {
            took.push((prev, typed.elapsed()));
        }
        previous = Some((line, Instant::now()));
        if let Err(why) = type_one_line((line, echoed, asks), line_seconds, console, stdin) {
            failed.push(why);
            break;
        }
    }
    // One more, for the last line: every other answer is bounded by the next line's wait, and
    // the last one has no next line. Without this the transcript is read while the final
    // command is still running.
    let last_bound = previous.map_or(line_seconds, |(prev, _)| run_bound(prev, line_seconds));
    if failed.is_empty() && probe() != Probe::Panic && !console.wait_for_prompt(last_bound) {
        failed.push("the prompt never came back after the last line".to_string());
    }
    if let (true, Some((prev, typed))) = (failed.is_empty(), previous) {
        took.push((prev, typed.elapsed()));
    }
    took
}

/// **Press `^C` once more under an interrupted line whose prompt never came back**, and give the
/// shell a few seconds to say what it still waits for, so the transcript this failure prints shows
/// it. A shell that says nothing is stuck outside its wait (nifeos/nife#4780, whose merge groups
/// lost the prompt after `swish -c`'s `^C`).
fn ask_what_it_waits_for(
    previous: Option<(&str, Instant)>,
    console: &Console,
    stdin: &mut std::process::ChildStdin,
) {
    let Some((line, _)) = previous else {
        return;
    };
    if !SWISH_CHECK_INTERRUPTED.contains(&line) {
        return;
    }
    let at = console.mark();
    if stdin.write_all(&[0x03]).is_ok() && stdin.flush().is_ok() {
        let _ = console.wait_after(at, "^C again", 5);
    }
}

/// **How long `line` may run, typed to prompt-back.** `rg`'s lines ([`RG_LINE_SECONDS`],
/// [`RG_WALK_SECONDS`]) and the 64 MiB spawn ([`WINDOW_LINE_SECONDS`]) have bounds of their own;
/// every other line has `line_seconds`.
fn run_bound(line: &str, line_seconds: u64) -> u64 {
    if line == RG_WALK_LINE {
        RG_WALK_SECONDS
    } else if line.contains(crate::disk::INSTALLED_STD_ECHO_WINDOW) {
        line_seconds.max(WINDOW_LINE_SECONDS)
    } else if line.contains(crate::disk::INSTALLED_RIPGREP)
        || crate::swish_check::script::FROM_BASALT.contains(&line)
    {
        line_seconds.max(RG_LINE_SECONDS)
    } else {
        line_seconds
    }
}

/// **Type one script line at a prompt that is ready for it**, wait for its echo, and press `^C`
/// under a line [`SWISH_CHECK_INTERRUPTED`] names once it says it is running. `Err` says which
/// step failed.
fn type_one_line(
    (line, echoed, asks): (&str, &str, Option<(&str, &str)>),
    line_seconds: u64,
    console: &Console,
    stdin: &mut std::process::ChildStdin,
) -> Result<(), String> {
    let at = console.mark();
    if speaks_in_the_background(line) {
        console.speech.lock().expect("speech lock").expect_one();
    }
    // A line abandoned with `^C` is sent without Enter: the shell has already discarded
    // it and painted a fresh prompt, which the next line's wait reads.
    let enter = if interrupted_at_prompt(line) {
        ""
    } else {
        "\n"
    };
    // **`NIFE_SWISH_ENTER_PAUSE_MS` types like a person**: the line, a pause, then Enter
    // (2026-10-04 UTC, name provisional). Past the system log service's 250 ms flush, any
    // kernel line queued at the prompt is drawn above a redraw of the whole typed line,
    // which is the window the noteless flake fell into once in hundreds of runs; this
    // opens it on every line, so [`without_redraws`] is tested by a boot and not by luck.
    // `--input-race` sets its own, so Enter lands inside the input driver's hold.
    let pause = std::env::var("NIFE_SWISH_ENTER_PAUSE_MS")
        .ok()
        .and_then(|milliseconds| milliseconds.parse().ok())
        .or((probe() == Probe::InputRace).then_some(INPUT_RACE_ENTER_PAUSE_MILLISECONDS))
        .map(Duration::from_millis);
    let typed = match pause {
        Some(p) if !enter.is_empty() => {
            let first = write!(stdin, "{line}").and_then(|()| stdin.flush());
            std::thread::sleep(p);
            first.and_then(|()| write!(stdin, "{enter}"))
        }
        _ => write!(stdin, "{line}{enter}"),
    };
    if typed.is_err() || stdin.flush().is_err() {
        return Err(format!("could not type `{line:?}` at the prompt"));
    }
    let echo_bound = if line.contains(crate::disk::INSTALLED_RIPGREP) {
        line_seconds.max(RG_LINE_SECONDS)
    } else {
        line_seconds
    };
    if !console.wait_after(at, &format!("{echoed}\n"), echo_bound) {
        return Err(format!("the prompt never echoed `{echoed}` for {line:?}"));
    }
    // **A question, answered once it is asked** (milestone 892): the reply goes to the running
    // program, whose read the terminal's line discipline answers with what was typed.
    if let Some((cue, reply)) = asks {
        if !console.wait_after(at, cue, line_seconds) {
            return Err(format!("`{line}` never asked {cue:?}"));
        }
        if writeln!(stdin, "{reply}").is_err() || stdin.flush().is_err() {
            return Err(format!("could not answer {cue:?} under `{line}`"));
        }
    }
    if SWISH_CHECK_INTERRUPTED.contains(&line) {
        if !console.wait_after(at, SWISH_CHECK_RUNNING, line_seconds) {
            return Err(format!(
                "`{line}` never said it was running under supervision ({SWISH_CHECK_RUNNING:?})"
            ));
        }
        // A line whose `^C` comes late waits for the job's cue, then the pause, so the parent has
        // seen many beats end with no `^C` (nifeos/nife#4811).
        if let Some((_, cue, milliseconds)) = INTERRUPTED_LATE.iter().find(|(l, _, _)| *l == line) {
            if !console.wait_after(at, cue, line_seconds) {
                return Err(format!("`{line}` never printed {cue:?}"));
            }
            std::thread::sleep(Duration::from_millis(*milliseconds));
        }
        // ETX, the byte a terminal sends for `^C`, with no newline: the line editor acts on
        // it the moment it arrives.
        if stdin.write_all(&[0x03]).is_err() || stdin.flush().is_err() {
            return Err(format!("could not press ^C under `{line}`"));
        }
    }
    if SWISH_CHECK_SUSPENDED.contains(&line) {
        if !console.wait_after(at, SWISH_CHECK_RUNNING, line_seconds) {
            return Err(format!(
                "`{line}` never said it was running under supervision ({SWISH_CHECK_RUNNING:?})"
            ));
        }
        // SUB, the byte a terminal sends for `^Z`.
        if stdin.write_all(&[0x1a]).is_err() || stdin.flush().is_err() {
            return Err(format!("could not press ^Z under `{line}`"));
        }
    }
    Ok(())
}

/// **Report what each typed line cost**, and fail a leg whose median line is far off its own
/// baseline.
fn report_line_times(
    arch: &str,
    kvm: bool,
    line_seconds: u64,
    mut took: Vec<(&str, Duration)>,
    failed: &mut Vec<String>,
) {
    // Every line's time, in script order, when that was asked for. `NIFE_SHOW_LINE_TIMES`
    // prints the table alone and `NIFE_SHOW_TRANSCRIPT` prints it beside the whole transcript
    // (which is what a person reading a session wants and far too much text to diff a
    // before/after measurement out of). The split exists for exactly that: the paint path's
    // legs are priced by this table (`SWISH_CHECK_X86_LINE_SECONDS`'s own doc), and a lane that
    // changes the paint path needs the table from two runs, not two transcripts.
    if std::env::var_os("NIFE_SHOW_TRANSCRIPT").is_some()
        || std::env::var_os("NIFE_SHOW_LINE_TIMES").is_some()
    {
        for (l, d) in &took {
            eprintln!("swish-check ({arch}): {:6.2}s  {l}", d.as_secs_f64());
        }
    }
    // **The leg's median line against its own baseline** (milestone 722 (swish-check
    // fails a leg that costs five times the others per line)): a cost defect
    // shows as a leg far off its own history, which a per-line bound sized to hide a real hang
    // cannot see. See [`LEG_COST_BASELINE`] for why this is not a comparison between legs.
    let accel = if kvm { "kvm" } else { "tcg" };
    let seconds: Vec<f64> = took.iter().map(|(_, d)| d.as_secs_f64()).collect();
    let cost = leg_cost_verdict(arch, accel, &seconds);
    eprintln!(
        "swish-check ({arch}): median {:.2}s a line under {accel}{}",
        cost.median,
        match cost.baseline {
            Some(b) => format!(
                ", baseline {b:.2}s, limit {:.2}s ({LEG_COST_FACTOR}x)",
                b * LEG_COST_FACTOR
            ),
            None => ", no baseline row".to_string(),
        }
    );
    if cost.over {
        failed.push(format!(
            "{arch} under {accel} costs a median {:.2}s a line, over {LEG_COST_FACTOR}x its \
             baseline {:.2}s. A leg this far off its own history is a cost defect rather than \
             a hang (milestone 628 was a runnable boot thread halting until the next tick; \
             nifeos/record:notes/benchmarks/swish-check-x86-leg.md). If this host is simply slower, measure \
             it and add a row to `LEG_COST_BASELINE` with the source.",
            cost.median,
            cost.baseline.unwrap_or(0.0)
        ));
    }
    took.sort_by_key(|t| std::cmp::Reverse(t.1));
    let total: Duration = took.iter().map(|(_, d)| *d).sum();
    eprintln!(
        "swish-check ({arch}): {} lines in {:.1}s; slowest, against a {line_seconds}s \
         bound per line: {}",
        took.len(),
        total.as_secs_f64(),
        took.iter()
            .take(3)
            .map(|(l, d)| format!("`{l}` {:.1}s", d.as_secs_f64()))
            .collect::<Vec<_>>()
            .join(", "),
    );
}

/// **Read each typed line's answer out of the transcript and check it**: one complaint per wanted
/// phrase missing (unless the kernel's own splice explains it, which `one_answer_failures`
/// reports instead), per `^C`'d line that answered, and per tagged job that did not run.
///
/// Walked in order with a moving cursor, not searched. The script types `wc < gate.txt`
/// twice on purpose and the two answers are the whole point of the append arm, so a search
/// that found either one would read the same answer for both lines and pass a `>>` that had
/// truncated.
fn answer_failures(
    script: &[Line],
    transcript: &str,
    skipped: &dyn Fn(&str) -> bool,
) -> Vec<String> {
    let mut failed = Vec::new();
    let mut cursor = 0usize;
    for (i, l) in script.iter().enumerate() {
        if skipped(l.typed) {
            continue;
        }
        let Some((answer, next)) = swish_check_answer(transcript, cursor, l.echoed) else {
            failed.push(format!("`{}` produced no answer at all", l.echoed));
            continue;
        };
        cursor = next;
        // Everything between this line's answer and the next typed line's echo, for a
        // failure to say whether the wanted text was written and the answer cut short.
        let next_echo = script[i + 1..]
            .iter()
            .find(|l| !skipped(l.typed))
            .map(|l| format!("$ {}\n", l.echoed));
        let begun = next - answer.len();
        let until = next_echo
            .and_then(|e| transcript[next..].find(&e).map(|at| next + at))
            .unwrap_or(transcript.len());
        failed.extend(one_answer_failures(l, answer, &transcript[begun..until]));
    }
    failed
}

/// The complaints about one line's `answer`; `before_next` is the transcript from that answer up
/// to the next typed line's echo.
fn one_answer_failures(l: &Line, answer: &str, before_next: &str) -> Vec<String> {
    let Line {
        typed,
        echoed: line,
        jobs,
        answer: want,
        ..
    } = *l;
    let mut failed = Vec::new();
    // **A line abandoned with `^C` ran nothing** (DECISIONS §227 option D): the
    // shell edits its own line now, so `^C` at the prompt is a byte its editor
    // turns into a discard. Anything between the echo and the next prompt means
    // the line ran anyway.
    if interrupted_at_prompt(typed) && !answer.trim().is_empty() {
        failed.push(format!(
            "{typed:?} was abandoned with ^C and still answered {:?}",
            answer.trim()
        ));
    }
    // **Every wanted phrase, not the first**, because one answer can carry several
    // independent claims and checking one of them makes the rest decoration. `caps`
    // is the case that forced it: it prints the shell's whole endowment, and a gate
    // that read only the clock row would pass a boot that had stopped granting the
    // shell a directory, which is the wiring the headline of milestone 31 (a capability
    // shell: designation is authorization) rests on.
    // **And whether the program said it anyway** (the noteless flake, 2026-10-04
    // UTC): an answer cut short by something the gate read as a prompt is a
    // misread transcript, not a silent program, and the line says which.
    // **And whether the kernel wrote over the answer** (run 40640221952, 2026-10-28): the
    // capability-slot gauge reached the UART through the counted fallback
    // (kernel/src/kernel_log.rs's BUGS) while this program's answer was being written, and
    // the splice destroyed the greeting byte by byte. The phrase is still demanded whole, in
    // order; only the kernel's own wedged bytes are stepped over, and only when they carry
    // the kernel's words as evidence. A silent program, or a userspace splice, still fails.
    for want in want {
        if answer.contains(want) {
            continue;
        }
        if let Marker::Interleaved(intruder) = find_marker(answer, want)
            && kernel_wrote_the_intruder(&intruder)
        {
            eprintln!(
                "swish-check: read {want:?} in `{line}`'s answer only after stepping over {} \
                 characters another writer had spliced through it. Every byte of the phrase is \
                 present and in order, and the intruding text ({intruder:?}) carries the kernel's \
                 own words, so a kernel line was written straight to the UART over this answer \
                 (the counted fallback, kernel/src/kernel_log.rs's BUGS) rather than the answer \
                 being lost. NOT treated as a failure; the splice is the defect, and \
                 nifeos/record:notes/swish-check-flake.md records its family.",
                intruder.chars().count()
            );
            continue;
        }
        let misread = if before_next.contains(want) {
            "; the wanted text is in the transcript before the next line's \
             echo, so the program wrote it and the gate cut the answer short \
             (see `without_redraws`)"
        } else {
            ""
        };
        failed.push(format!(
            "`{line}` answered {:?}, wanted {want:?}{misread}",
            answer.trim()
        ));
    }
    // **And a line that runs jobs ran them** ([`Line`]'s doc): the summary's job
    // count is summed from these tags, so a tagged line whose job was never built
    // must fail here, including the ones whose answer is checked by a later line.
    if jobs > 0
        && let Some(said) = JOB_DID_NOT_RUN.iter().find(|s| answer.contains(**s))
    {
        failed.push(format!(
            "`{line}` runs {jobs} job(s) and one did not run: its answer carries \
             {said:?} ({:?})",
            answer.trim()
        ));
    }
    failed
}

/// **And `rg`'s walk found exactly what the host's found** (milestone 121 (`ripgrep` on nife:
/// enumeration as a capability, and what the walk costs)), which no list of
/// wanted phrases can say: a phrase list passes an answer that dropped a directory.
fn rg_walk_failure(arch: &str, transcript: &str) -> Option<String> {
    // Only a boot whose script types the walk asks, so an answer that cannot be found is a failure:
    // passing it would let the one check no phrase list can make go quiet.
    let Some((answer, _)) = swish_check_answer(transcript, 0, RG_WALK_LINE) else {
        return Some(format!(
            "`{RG_WALK_LINE}` was typed and its answer is not in the transcript"
        ));
    };
    let expected = crate::disk::ripgrep_walk_expected();
    match std::fs::read_to_string(&expected)
        .map_err(|e| format!("{}: {e}", expected.display()))
        .and_then(|want| rg_walk_verdict(answer, &want))
    {
        Ok(said) => {
            eprintln!("swish-check ({arch}): {said}");
            None
        }
        Err(why) => Some(why),
    }
}

/// **A name asked at the prompt must reach the name server** (milestone 892 (a std program at the
/// prompt holds the network and a name resolver)). [`RESOLVING_LINE`]'s listed location is the one
/// name a program resolves at this prompt. Under slirp the lease's 10.0.2.3 forwards to the host's
/// resolver, which knows no `.test` name, so the answer is `NotFound` with a network and
/// `TimedOut` without one; neither is asserted. What is refused is `NetworkUnreachable`: the
/// resolver's own socket was refused a step, and no query left the guest. Nothing else here
/// notices, because `jig` falls back to the address the sources give, so every other line passes
/// on a boot where no name resolves.
///
/// Falsification: replayable `xtask/falsifications/swish_check.boot.resolver_refusal_failure.patch`
fn resolver_refusal_failure(transcript: &str) -> Option<String> {
    let (answer, _) = swish_check_answer(transcript, 0, RESOLVING_LINE)?;
    let refused = answer
        .lines()
        .find(|l| l.contains(": NetworkUnreachable"))?;
    Some(format!(
        "`{RESOLVING_LINE}` asked a name that never reached the name server: {:?}. The resolver \
         the progenitor started was refused a network step (the parentheses name it), so no \
         program at this prompt can resolve a name; `build_domain_name_resolver`'s endowment is \
         the first place to look.",
        refused.trim()
    ))
}

/// **Nothing may have died** (milestone 233 (`login` dies on every boot, and the boot says it is
/// ready)): the kernel's report of killing a user thread anywhere in `transcript`, the typed script
/// included, as a failure line; `None` when there is none. Nothing in `SWISH_CHECK_SCRIPT` traps
/// on purpose: its failing lines are refusals, so a trap is a real regression. Reads the first two
/// of `KERNEL_FAULT_TOKENS`, the pair `kernel_wrote_during_boot` reads, since a fault during the
/// boot is also what can shuffle a console line. A deliberate trap was measured against this
/// check (milestone 230 (`script/shell-check` is red on `main`) named it); nifeos/record:notes/swish-check-boot.md
/// has the result, including the hang a trapped command leaves in the shell. The self-test's named
/// subjects are already out of `transcript` ([`after_hand_over`]).
pub(super) fn kernel_fault_failure(transcript: &str) -> Option<String> {
    let at = transcript.find(KERNEL_FAULT_TOKENS[0])?;
    if !transcript[at..].contains(KERNEL_FAULT_TOKENS[1]) {
        return None;
    }
    let line = transcript[at..].lines().next().unwrap_or("").trim_end();
    Some(format!(
        "the kernel reported killing a user thread during this run: {line:?}. Every \
         program this boot starts is supposed to survive it, and one that does not is \
         invisible everywhere else: the progenitor's own report says what the progenitor measured, not what \
         stayed alive. The transcript below has the fault's registers, and `llvm-objdump -d` \
         on the program at that `pc` names the function."
    ))
}

/// **The capability-slot gauge** (milestone 231 (nothing counts how many capability slots a boot
/// actually uses)), read from `raw_after_hand_over`, since [`GaugeFilter`] takes it out of the
/// view the waits read. A failure line when the gauge is missing (a gauge that stopped printing
/// is one nobody would miss) or says `ABOVE`, past the peak
/// `kernel::capability_object::CAPABILITY_TABLE_PEAK_MEASURED` records. That constant is a measurement, so the
/// fix is to measure, update it, and re-read the headroom arithmetic beside
/// `CAPABILITY_TABLE_SLOTS`. See nifeos/record:notes/swish-check-boot.md.
fn slot_gauge_failure(arch: &str, raw_after_hand_over: &str) -> Option<String> {
    match raw_after_hand_over
        .lines()
        .rfind(|l| l.contains(SLOT_GAUGE))
    {
        Some(line) => {
            eprintln!("swish-check ({arch}):{}", line.trim_end());
            line.contains("ABOVE").then(|| {
                format!(
                    "this boot used more capability slots than the tree records: {:?}. The \
                     number beside CAPABILITY_TABLE_SLOTS in kernel/src/capability_object.rs is now stale; \
                     measure, update CAPABILITY_TABLE_PEAK_MEASURED, and re-read that constant's \
                     headroom arithmetic rather than raising the ceiling reflexively.",
                    line.trim()
                )
            })
        }
        None => Some(format!(
            "the boot never printed {SLOT_GAUGE:?}. The kernel says this from the scheduler's \
             idle loop once the mark has settled (kernel::capability_object::report_peak), so either the boot \
             never idled or the gauge stopped being printed; the second is the one that matters, \
             because it is the only thing standing between this tree and a fourth reactive raise \
             of CAPABILITY_TABLE_SLOTS."
        )),
    }
}

/// **And the progenitor's stack gauge** (milestone progenitor-stack (provisional)), the same
/// shape as the slot gauge for the same reason: its stack was raised three times, each time by
/// overflowing it. The line must be there, and it must not say `BELOW`, which is the kernel's word
/// for a boot that left less than `kernel::progenitor_stack::HEADROOM_FLOOR` of the stack unused.
/// Every line is echoed with the prompt line it followed, which makes the transcript a per-command
/// measurement: a line after `jig install greeting@0.1.0` is that path.
fn stack_gauge_failures(
    arch: &str,
    gauges: &Mutex<Vec<(usize, String)>>,
    filtered: &str,
) -> Vec<String> {
    let gauges: Vec<(String, &str)> = gauges
        .lock()
        .expect("gauge lock")
        .iter()
        .filter(|(_, line)| !line.contains(SLOT_GAUGE))
        .map(|(at, line)| (line.clone(), gauge_follows(filtered, *at)))
        .collect();
    let mut failed = Vec::new();
    for (gauge, after) in &gauges {
        eprintln!("swish-check ({arch}): {gauge}  [after {after:?}]");
        if gauge.contains("BELOW") {
            failed.push(format!(
                "the progenitor's stack came within its headroom floor: {gauge:?}, after \
                 {after:?}. Something on that path grew a frame; nifeos/record:notes/stack/progenitor-stack.md says how \
                 to list the progenitor's largest frames. Trim the frame, or raise \
                 PROGENITOR_STACK_PAGES in kernel/src/user/progenitor_boot.rs, measurement beside it."
            ));
        }
    }
    if gauges.is_empty() {
        failed.push(format!(
            "the boot never printed {:?}. The kernel says this from the scheduler's idle loop, and \
             on every architecture (kernel::progenitor_stack); a gauge that stopped \
             printing is how the stack got raised three times by overflowing it.",
            GaugeFilter::NEEDLE.trim()
        ));
    }
    failed
}

/// **And the job pool came back** (lane fix/riscv64-progenitor-oom, 2026-10-03 UTC). `free`'s
/// `Yours:` line is the progenitor's job pool as `MemoryRegion::USAGE` sees it, and a pool whose
/// regions all came back holds `free` itself and little else. Until that date a region returned
/// out of order stayed a hole for the rest of the boot, so the two pipelines before this line
/// left two regions behind on every run, every architecture, and the races that sometimes added
/// more were what ran the pool out under `std_exerciser`. That leak was in the transcript all
/// along, as 576 used, and nothing read it: this is the read that turns it from intermittent
/// into a failure on every run.
fn job_pool_failure(filtered: &str) -> Option<String> {
    let used = yours_used_kibibytes(filtered)?;
    (used > YOURS_CEILING_KIBIBYTES).then(|| {
        format!(
            "`free` reports {used} KiB of the progenitor's job pool in use, above the \
             {YOURS_CEILING_KIBIBYTES} KiB that `free` itself and one job the reaper has not reached yet \
             account for. Something left a region behind: memory_regions' \
             `RegionTable::return_to_parent` is where a returned job's pages go back, and \
             nifeos/record:notes/swish-check-flake.md has how this was traced."
        )
    })
}

/// **And a hundred jobs the shell held left its budget as they found it** (milestone 933 (every job
/// is built the way a supervised job is)). `free`'s `Yours:` row is the shell's budget as
/// `MemoryRegion::USAGE` sees it, read once before the hundred jobs of `script::CYCLES_BEFORE` and
/// once after `script::CYCLES_AFTER`; the second may not be larger than the first. `None` when the
/// script has no such pair, as on a leg that skips it.
fn held_cycles_failure(filtered: &str) -> Option<String> {
    let (_, from_before) = filtered.split_once(CYCLES_BEFORE)?;
    let before = yours_used_kibibytes(from_before)?;
    let (_, from_after) = from_before.split_once(CYCLES_AFTER)?;
    let after = yours_used_kibibytes(from_after)?;
    (after > before).then(|| {
        format!(
            "`free` reports {after} KiB of the shell's budget in use after a hundred held jobs, \
             against {before} KiB before them. Something a held job cost was not given back: its \
             region (`held::collect`), or the pages a request carried (the argv and name-set pages \
             `release_argv` returns)."
        )
    })
}

/// **And `swish -c` gave back every capability slot it used** (nifeos/nife#4780, #4811). The
/// kernel prints the slot gauge only when the boot's peak rises, so a gauge taken out between the
/// third child line's echo and `CYCLES_AFTER`'s echo means the child lines kept slots. `None` when
/// the script has no cycles.
fn child_cycles_slot_failure(
    gauges: &Mutex<Vec<(usize, String)>>,
    filtered: &str,
) -> Option<String> {
    let start = filtered.find(CYCLES_BEFORE)?;
    let from = filtered[start..]
        .match_indices(CHILD_CYCLE_LINE)
        .nth(2)
        .map(|(offset, _)| start + offset)?;
    let to = from + filtered[from..].find(CYCLES_AFTER)?;
    // A gauge printed before the third line's echo has `at == from` and belongs to the second line.
    let readings: Vec<String> = gauges
        .lock()
        .expect("gauge lock")
        .iter()
        .filter(|(at, line)| line.contains(SLOT_GAUGE) && from < *at && *at <= to)
        .map(|(_, line)| line.trim().to_string())
        .collect();
    (!readings.is_empty()).then(|| {
        format!(
            "the boot's capability-slot peak rose while `swish -c` lines ran after their footprint \
             was already counted: {readings:?}. A `swish -c` line kept slots it did not give back; \
             `wait_for_child` in components/src/swish/isolation.rs is where the child's region slot \
             is deleted."
        )
    })
}

/// **Say what a passing boot proved**: the scriptless keyboard boot's launch, the second boot's
/// packages, or the first boot's whole script.
fn report_leg_passed(leg: &Leg) {
    let Leg {
        arch,
        x86,
        script,
        fresh,
        graphics,
        ref programs,
        ..
    } = *leg;
    if !fresh && script.is_empty() {
        eprintln!(
            "swish-check ({arch}): rebooted against the same disk with a gpu and a keyboard and \
             launched `graphical_terminal` from the prompt"
        );
        return;
    }
    if !fresh {
        eprintln!(
            "swish-check ({arch}): rebooted against the same disk, ran the two packages installed \
             before the reboot, removed one and saw its vouch gone while the other still ran, \
             rolled back, and ran it again, then fetched the distribution's index over pinned TLS, \
             refused a lying copy by its digest and installed a package only the index vouches \
             for{}",
            if graphics.is_some() {
                ", then launched `graphical_terminal` from the prompt with a gpu and no keyboard"
            } else {
                ""
            }
        );
        return;
    }
    // Summed from the lines this leg typed, so an omitted line (see [`swish_check_omits`]) and
    // a skipped `std_exerciser` take their jobs with them; every tagged line was checked above
    // for a job that did not run. Until 2026-09-26 this was a hand-kept word per leg (27 on
    // aarch64 with `std_exerciser`), which undercounted the real 45 by eighteen.
    let jobs: u32 = script
        .iter()
        .filter(|l| !leg.skips(l.typed))
        .map(|l| u32::from(l.jobs))
        .sum();
    if x86 {
        let omitted: Vec<&str> = script
            .iter()
            .map(|l| l.typed)
            .filter(|line| swish_check_omits(arch, line).is_some())
            .collect();
        eprintln!(
            "swish-check (x86_64): booted under OVMF from \\EFI\\BOOT\\BOOTX64.EFI; ran {} \
             of {} lines, omitting {}: {:?}",
            script.len() - omitted.len(),
            script.len(),
            omitted.len(),
            omitted,
        );
    }
    let std_ran = if programs.std_built {
        ", one of them a `std` program built in the layout nife's `std` reads"
    } else {
        ""
    };
    let network = if x86 {
        "reached the network twice through the stack the kernel built on the e1000e and \
         refused it to a program that did not declare it, ran bytes nobody vouched for holding \
         nothing the line did not grant but the two pages, vouched for them as the owner and \
         rolled the vouch back, "
    } else {
        "reached the network twice through the stack the progenitor built and refused it to a \
         program that did not declare it, ran bytes nobody vouched for holding nothing the line \
         did not grant but the two pages, vouched for them as the owner and rolled the vouch \
         back, "
    };
    eprintln!(
        "swish-check ({arch}): the prompt booted, piped, redirected, appended, named a \
         file to a reader, read the clock, timed a command with a clock of its own, kept \
         a declared second stream off the redirection, previewed a directory grant and \
         then removed exactly the name it designated through a caretaker the progenitor built for \
         that one command, swept a \
         match too large to hand over in batches whose authority is exactly what each was \
         designated, named a file whose name has a space in it, searched an installed \
         documentation store and got back pages a following line could then designate, \
         rendered one of those pages straight at the prompt with no `| wc` in front of it, ran \
         a && past a command that succeeded and not past one it refused, {network}stopped a \
         supervised job with ^C and tore down one that ignored it, and ran \
         {jobs} jobs through bounded budgets, the progenitor's job pool and the shell's own, after \
         the progenitor gave its construction budget away{std_ran}"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `--window-image` row does not run `cargo xtask basalt-fetch`, which holds only while its
    /// boot types nothing from basalt; the first boot of every other leg does.
    #[test]
    fn only_the_window_boot_types_nothing_from_basalt() {
        let from_basalt = |script: &[Line]| {
            script
                .iter()
                .any(|l| OptionalPrograms::needs_basalt(l.typed))
        };
        assert!(from_basalt(&SWISH_CHECK_SCRIPT));
        assert!(!from_basalt(SWISH_CHECK_WINDOW_IMAGE_BOOT));
    }

    /// A directory holding `files`, each written in the order given, so a later one is no older.
    fn image_with(name: &str, files: &[&str]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("nife-whole-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for file in files {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"x").unwrap();
        }
        dir
    }

    /// Set `file`'s modification time an hour before now.
    fn age(dir: &std::path::Path, file: &str) {
        let hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::File::options()
            .write(true)
            .open(dir.join(file))
            .unwrap()
            .set_modified(hour_ago)
            .unwrap();
    }

    #[test]
    fn a_composed_image_is_whole_only_with_its_recipes_and_a_boot_file_no_older_than_its_archive() {
        let whole = image_with("whole", &["initrd.img", "kernel", "recipes/r.nifepkg"]);
        assert_eq!(composed_image_is_whole("aarch64", &whole), Ok(()));

        let no_archive = image_with("no-archive", &["kernel"]);
        let refused = composed_image_is_whole("riscv64", &no_archive).unwrap_err();
        assert!(
            refused.starts_with("no ") && refused.ends_with("initrd.img"),
            "{refused}"
        );

        let no_kernel = image_with("no-kernel", &["initrd.img"]);
        let refused = composed_image_is_whole("aarch64", &no_kernel).unwrap_err();
        assert!(refused.ends_with("kernel"), "{refused}");

        let stale = image_with("stale", &["initrd.img", "kernel", "recipes/r.nifepkg"]);
        age(&stale, "kernel");
        let refused = composed_image_is_whole("aarch64", &stale).unwrap_err();
        assert!(refused.contains("is older than"), "{refused}");

        // x86_64 boots the loader in `esp/`, not the kernel beside it.
        let x86 = image_with(
            "x86",
            &[
                "initrd.img",
                "kernel",
                "esp/EFI/BOOT/BOOTX64.EFI",
                "recipes/r.nifepkg",
            ],
        );
        assert_eq!(composed_image_is_whole("x86_64", &x86), Ok(()));
        age(&x86, "esp/EFI/BOOT/BOOTX64.EFI");
        assert!(composed_image_is_whole("x86_64", &x86).is_err());
        let x86_no_loader = image_with("x86-no-loader", &["initrd.img", "kernel"]);
        assert!(composed_image_is_whole("x86_64", &x86_no_loader).is_err());

        // A release composition copies no recipe packages, and the seed needs them.
        let release = image_with("release", &["initrd.img", "kernel"]);
        let refused = composed_image_is_whole("aarch64", &release).unwrap_err();
        assert!(refused.contains("--test"), "{refused}");

        for dir in [
            whole,
            no_archive,
            no_kernel,
            stale,
            x86,
            x86_no_loader,
            release,
        ] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// A transcript of the cycle window: `CYCLES_BEFORE`, four child lines (each a typed echo and
    /// its answer), then `CYCLES_AFTER`. Returns the text and the offset of the third echo.
    fn child_cycle_transcript() -> (String, usize) {
        let mut text = format!("{CYCLES_BEFORE}\nYours: 1 KiB\n");
        let mut third = 0;
        for n in 0..4 {
            if n == 2 {
                third = text.len();
            }
            text.push_str(&format!("{CHILD_CYCLE_LINE}\nbudget back\n"));
        }
        text.push_str(&format!("{CYCLES_AFTER}\nYours: 1 KiB\n"));
        (text, third)
    }

    fn gauge_at(at: usize) -> Mutex<Vec<(usize, String)>> {
        Mutex::new(vec![(at, format!("{SLOT_GAUGE} 40 of 64 at peak"))])
    }

    #[test]
    fn a_slot_gauge_inside_the_child_cycles_fails() {
        let (text, third) = child_cycle_transcript();
        let failure = child_cycles_slot_failure(&gauge_at(third + 1), &text).unwrap();
        assert!(failure.contains("wait_for_child"), "{failure}");
        assert!(failure.contains("40 of 64"), "{failure}");
    }

    #[test]
    fn a_slot_gauge_at_the_third_echo_belongs_to_the_second_line() {
        let (text, third) = child_cycle_transcript();
        assert_eq!(child_cycles_slot_failure(&gauge_at(third), &text), None);
    }

    #[test]
    fn no_slot_gauge_in_the_child_cycles_passes() {
        let (text, _) = child_cycle_transcript();
        assert_eq!(
            child_cycles_slot_failure(&Mutex::new(Vec::new()), &text),
            None
        );
    }

    #[test]
    fn a_transcript_without_the_cycles_has_no_slot_verdict() {
        let (_, third) = child_cycle_transcript();
        let text =
            format!("{CHILD_CYCLE_LINE}\n{CHILD_CYCLE_LINE}\n{CHILD_CYCLE_LINE}\n{CYCLES_AFTER}\n");
        assert_eq!(child_cycles_slot_failure(&gauge_at(third + 1), &text), None);
    }
}
