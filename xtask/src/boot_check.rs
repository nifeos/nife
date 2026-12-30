//! The boot ladder's gate (milestone 268, item 6).

use std::process::Command;

use crate::archive::{
    has_initial_ramdisk_riscv64, has_initial_ramdisk_x86, initial_ramdisk_path,
    riscv64_initial_ramdisk_path, x86_initial_ramdisk_path,
};
use crate::arguments::{Arch, Flag, Words};
use crate::host::run;
use crate::suite::ArchLegs;
use crate::{RISCV64_TARGET, RUNNER, TARGET, X86_TARGET, profile_dir, user};

/// **Boot every architecture's default kernel and fail if it does not climb the whole ladder**:
/// the configuration `cargo xtask run` gives a person (nothing else in CI boots the default riscv64
/// or `x86_64` kernel), through the machine description (`Stage::Machine`), every boot self-test's
/// printed verdict, and up to the `swish` prompt. `--inject` rebuilds with `--features
/// self_test_injection`, which fails one check in each half, and requires red naming both: a gate
/// only seen green is untested.
///
/// Each architecture then boots again with one component of the archive unvouched
/// ([`crate::refused_component`]), and must say so and still reach the prompt.
///
/// The ladder boot attaches the archive but no disk: nothing here types, so `<` and `>` are `swish-check`'s. The
/// archive costs about six seconds; `x86_64` boots PVH `-kernel`, not the UEFI image `swish-check`
/// pays minutes for under OVMF, since the prompt reaches COM1 either way. See nifeos/record:notes/boot-ladder.md.
///
/// # BUGS
///
/// - `quiet_after` is off from `Stage::CoreRuns` up, below the prompt on riscv64, so a wedge there
///   waits for the 180-second cap.
/// - The prompt rung is the shell's banner, not `$ ` (`boot_ladder`'s `BUGS`): it proves
///   `swish` started, not that it takes input; `swish-check` types.
/// - An emulator was once found orphaned after many `x86_64` boots, cause unknown; after a session,
///   `pgrep -l qemu` and walk `ps -o pid,ppid` before killing anything.
/// - A red verdict ends the watch early, so the report names the first failure, not the worst.
/// - Name provisional; calef has not ruled on `boot-check`.
pub(crate) fn boot_check() -> bool {
    let flags = [Flag::Value("--arch"), Flag::Switch("--inject")];
    let (legs, inject) = match Words::of_this_run("boot-check", &flags).and_then(|words| {
        let legs = words
            .arch()
            .map_err(|why| format!("boot-check: --arch {why}"))?;
        Ok((
            legs.map_or(ArchLegs::ALL, Arch::legs),
            words.has("--inject"),
        ))
    }) {
        Ok(read) => read,
        Err(why) => {
            eprintln!("{why}");
            return false;
        }
    };
    let legs = [legs.aarch64(), legs.riscv64(), legs.x86_64()];

    // TCG only, for `swish-check`'s reason: this boot never exits, so it is killed rather than
    // waited on, and there is nothing acceleration would buy a gate that spends its time waiting
    // for a line on a serial port.
    // SAFETY: xtask is single-threaded here. This runs on the main thread before any child that
    // reads the environment is spawned, and the only thread started below is `watch`'s reader,
    // which copies pipe bytes and never touches the environment.
    unsafe { std::env::remove_var("NIFE_ACCEL") };

    let mut ok = true;
    // The archive packer per architecture, and where it writes. The packer runs before the kernel
    // build: it writes the measurement manifest `kernel/build.rs` reads (milestone 22 (trusted
    // init) phase B.1), and a kernel built against a stale one refuses to load the progenitor.
    for (i, (arch, target, runner, pack, archive)) in [
        (
            "aarch64",
            TARGET,
            RUNNER,
            user as fn() -> bool,
            initial_ramdisk_path as fn() -> String,
        ),
        (
            "riscv64",
            RISCV64_TARGET,
            "helpers/qemu-runner-riscv64.sh",
            has_initial_ramdisk_riscv64 as fn() -> bool,
            riscv64_initial_ramdisk_path as fn() -> String,
        ),
        (
            "x86_64",
            X86_TARGET,
            "helpers/qemu-runner-x86_64.sh",
            has_initial_ramdisk_x86 as fn() -> bool,
            x86_initial_ramdisk_path as fn() -> String,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        if legs[i] && !boot_check_leg(arch, target, runner, inject, pack, archive) {
            ok = false;
        }
    }
    if ok {
        eprintln!();
        // Two sentences rather than one with a hole in it: an injected run **stops at the red
        // verdict** and never reaches the prompt, so a single wording would claim a rung that leg
        // deliberately did not climb.
        eprintln!(
            "{}",
            if inject {
                "boot-check: every architecture's self-test verdict came back RED, as the \
                 injection asked"
            } else {
                "boot-check: every architecture climbed the ladder to a shell prompt, and the \
                 self-test verdict on the way was green; each component the progenitor does \
                 without cost its service and not the prompt"
            },
        );
    }
    ok
}

/// One architecture's leg of [`boot_check`]. Packs the archive, builds, boots, watches for the
/// prompt, kills QEMU, and says what it found either way.
fn boot_check_leg(
    arch: &str,
    target: &str,
    runner: &str,
    inject: bool,
    pack: fn() -> bool,
    archive: fn() -> String,
) -> bool {
    eprintln!();
    eprintln!(
        "--- boot-check ({arch}): boot the default kernel and climb the ladder to the prompt{} ---",
        if inject {
            ", with a failure injected"
        } else {
            ""
        },
    );

    // Before the kernel, always: see the table in [`boot_check`].
    if !pack() {
        eprintln!("boot-check ({arch}): could not pack the userspace archive");
        return false;
    }

    let mut build = vec!["build", "-p", "kernel", "--target", target];
    if inject {
        build.extend_from_slice(&["--features", "self_test_injection"]);
    }
    if !run("cargo", &build) {
        return false;
    }

    let archive = archive();
    let archive = std::path::Path::new(&archive);
    let kernel = kernel_path(target);
    let Some(mut child) = start_boot_check_leg(arch, runner, &kernel, archive, &[]) else {
        return false;
    };

    // The same recognizer `cargo xtask board-console` points at a real board, which is the point:
    // a gate that used a second reader would be gating something the bench does not measure.
    let policy = boot_check_policy();

    let log_path = format!(
        "target/boot-check-{arch}{}.log",
        if inject { "-injected" } else { "" }
    );
    let Some(session) = watch_boot(arch, &mut child, &policy, &log_path) else {
        return false;
    };

    eprintln!("boot-check ({arch}): {}", session.summary());
    if let Some(line) = session.progress.machine_line() {
        eprintln!("boot-check ({arch}): {line}");
    }
    if let Some(line) = session.progress.self_test_line() {
        eprintln!("boot-check ({arch}): {line}");
    }

    // After an ordinary boot that passed, since each refused one is compared with nothing else.
    boot_check_verdict(&session, arch, inject, &log_path)
        && (inject || crate::refused_component::legs(arch, runner, &kernel, archive))
}

/// **Boot a kernel and its archive, watch the console to the prompt, and say whether it got
/// there**: milestone 909 (basalt composes the bootable image from its packages) gates an image
/// composed from packages, on `boot_check`'s own recognizer and policy so the composed boot is
/// judged exactly as a tree-built one is.
///
/// The paths are explicit because the composed kernel and archive are not the tree's: they are
/// `<out-dir>/kernel` and `<out-dir>/initrd.img`.
///
/// **The launch volume is attached** (milestone 990 (the base image's first installed-programs
/// table), item 2): a copy of `launch`, so the boot writes the copy and the image keeps its own
/// bytes, at virtio block slot 1, the slot the kernel and the progenitor give the file service
/// on all three architectures. [`launch_disks`] stages it.
pub(crate) fn boot_image(
    arch: &str,
    runner: &str,
    (kernel, archive): (&std::path::Path, &std::path::Path),
    launch: &std::path::Path,
) -> bool {
    eprintln!();
    eprintln!(
        "--- base-image ({arch}): boot the composed image and climb the ladder to the prompt ---"
    );
    let disk = match launch_disks(arch, launch) {
        Ok(disk) => disk,
        Err(complaint) => {
            eprintln!("base-image ({arch}): {complaint}");
            return false;
        }
    };
    let Some(mut child) =
        start_boot_check_leg(arch, runner, kernel, archive, &[("NIFE_DISK", disk)])
    else {
        return false;
    };
    let policy = boot_check_policy();
    let log_path = format!("target/base-image-{arch}.log");
    let Some(session) = watch_boot(arch, &mut child, &policy, &log_path) else {
        return false;
    };
    eprintln!("base-image ({arch}): {}", session.summary());
    boot_check_verdict(&session, arch, false, &log_path)
}

/// **Stage the disks a composed boot attaches**, under `target/base-image-<arch>-disks/`, and
/// return the path `NIFE_DISK` names. The runners derive every disk from that one name and put
/// the `-file.img` sibling at block slot 1, so the launch volume's copy goes there. Slot 0
/// must hold a disk for slot 1 to exist, and it holds the `nifefs` fixture every development
/// boot attaches (`mkdisk`'s bytes, in its two transports' files), which no shipped program reads.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/1131-boot-attaches-the-launch-volume.
fn launch_disks(arch: &str, launch: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let directory = crate::host::workspace_root().join(format!("target/base-image-{arch}-disks"));
    std::fs::create_dir_all(&directory)
        .map_err(|e| format!("cannot create {}: {e}", directory.display()))?;
    let fixture = crate::disk::nifefs_disk().ok_or("cannot build the nifefs fixture")?;
    let disk = directory.join("nifefs.img");
    for name in ["nifefs.img", "nifefs-pci.img"] {
        let path = directory.join(name);
        std::fs::write(&path, &fixture)
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }
    let copy = directory.join("nifefs-file.img");
    std::fs::copy(launch, &copy).map_err(|e| {
        format!(
            "cannot copy the launch volume {} to {}: {e}",
            launch.display(),
            copy.display()
        )
    })?;
    Ok(disk)
}

/// Read a boot's console to the policy's rung, then end the emulator. `None` after saying which
/// half failed; the log path is in the message, because the log is the diagnosis either way.
pub(crate) fn watch_boot(
    arch: &str,
    child: &mut std::process::Child,
    policy: &serial_console::watch::Policy,
    log_path: &str,
) -> Option<serial_console::watch::Session> {
    let stdout = child.stdout.take().expect("piped stdout");
    let mut sink: Box<dyn std::io::Write> = match std::fs::File::create(log_path) {
        Ok(f) => Box::new(std::io::BufWriter::new(f)),
        Err(e) => {
            eprintln!("boot-check ({arch}): cannot write {log_path}: {e}");
            stop_boot_check_leg(child);
            return None;
        }
    };
    // `stream_never_ends: false`: this is a pipe, so a zero-byte read means the emulator is gone.
    let session = serial_console::watch::watch(stdout, &mut *sink, policy, false);
    let _ = sink.flush();

    stop_boot_check_leg(child);

    match session {
        Ok(session) => Some(session),
        Err(e) => {
            eprintln!("boot-check ({arch}): reading the console failed: {e}");
            eprintln!("boot-check ({arch}): log at {log_path}");
            None
        }
    }
}

/// **Start an emulator** on `kernel` and `archive` with `disks` (the runner's variable for each and
/// its image), its console piped. `None` after saying why it did not start.
pub(crate) fn start_boot_check_leg(
    arch: &str,
    runner: &str,
    kernel: &std::path::Path,
    archive: &std::path::Path,
    disks: &[(&str, std::path::PathBuf)],
) -> Option<std::process::Child> {
    // The runner directly rather than through `cargo run`, so the process this owns is the
    // emulator (or, on x86, its wrapper; see the kill below). A `cargo run` in between would leave
    // the emulator alive when the kill lands on cargo, which is the leak AGENTS.md's QEMU rule
    // exists about.
    let mut cmd = Command::new(runner);
    cmd.arg(kernel);
    // The archive, and only the disks the caller names. `host::cargo` exports `NIFE_DISK` and
    // `NIFE_NET` into this process for every cargo call, and the aarch64 and `x86_64` runners treat
    // a `NIFE_DISK` naming a missing file as fatal, so the child's environment is set here rather
    // than inherited; an exported `NIFE_DISK` in a shell cannot change what this boots either.
    cmd.env("NIFE_INITIAL_RAMDISK", archive);
    cmd.env_remove("NIFE_DISK");
    cmd.env_remove("NIFE_NET");
    cmd.env_remove("NIFE_NVME");
    cmd.envs(disks.iter().map(|(name, image)| (name, image)));
    cmd.stdout(std::process::Stdio::piped());
    // The guest's own stderr is not interesting and QEMU's is, so it is left attached: a runner
    // that cannot find its emulator should say so on this terminal rather than into a pipe nobody
    // reads.
    match cmd.spawn() {
        Ok(child) => Some(child),
        Err(e) => {
            eprintln!("boot-check ({arch}): failed to start {runner}: {e}");
            None
        }
    }
}

/// The kernel a `cargo build` just put in the tree, for [`start_boot_check_leg`].
fn kernel_path(target: &str) -> std::path::PathBuf {
    crate::host::workspace_root().join(format!("target/{target}/{}/kernel", profile_dir()))
}

/// **What the leg waits for and how long**, in `serial_console`'s terms.
pub(crate) fn boot_check_policy() -> serial_console::watch::Policy {
    use serial_console::progress::Stage;

    serial_console::watch::Policy {
        // Generous: a debug kernel under TCG on a loaded CI runner is slow, and the cost of a
        // too-short cap is a red build that means nothing.
        total: std::time::Duration::from_secs(180),
        // **The top rung, on every architecture** (2026-09-19). `Stage::SelfTest` until then,
        // because `x86_64` could reach no prompt; see this module's "The top rung".
        until: Some(Stage::ShellBanner),
        // Each rung follows the one below it within milliseconds up to the verdict, and the
        // hand-over then loads and measures every program the progenitor builds, which is the one
        // gap in the ladder with real work in it. Half a minute of silence is a wedge rather than
        // slowness at any point in that.
        quiet_after: Some(std::time::Duration::from_secs(30)),
        // Keep reading after the rung arrives, so a verdict followed immediately by a panic is
        // reported as the panic rather than as a success. `watch`'s own doc records the capture
        // this defends against.
        settle: std::time::Duration::from_secs(2),
        // **The emulator's profile**: no firmware prologue (there is none on the `virt` or `q35`
        // machines to print `U-Boot SPL`), and no self-test check it must have, because these
        // machines attach no disk and, on riscv64, no entropy source. xenon's and radon's lists
        // name devices those boards have, and would read a QEMU leg's honest `absent` as a
        // failure.
        board: &serial_console::board::EMULATOR,
    }
}

/// Kill any QEMU the runner spawned before killing the runner itself.
fn stop_boot_check_leg(child: &mut std::process::Child) {
    // On `q35` the runner is a
    // *wrapper* that runs the emulator as a plain child rather than `exec`-ing into it, so
    // `child.kill()` alone orphans the emulator rather than ending it. The other two runners
    // `exec`, so this finds nothing there. Best effort, silent either way. Same reasoning as
    // `run_bench`; see notes/skills/qemu-hygiene/SKILL.md, "Never leave QEMU running".
    let _ = Command::new("pkill")
        .args(["-9", "-P", &child.id().to_string()])
        .status();
    let _ = child.kill();
    let _ = child.wait();
}

/// **Whether every self-test verdict line in `transcript` is green with a known total**, for the
/// boots whose gates read a transcript rather than a watch session: `script/test`'s screen, UEFI
/// and screen-mode boots. `absent` names are the machine's honest answer and pass, as in
/// `boot_check_policy`; a line that does not parse, names an unknown total, or lists a failure is
/// reported under `who` and refused. False without a message when no line carries a verdict head,
/// since those callers already report the missing marker.
///
/// Name: provisional.
pub(crate) fn self_test_verdict_is_green(who: &str, transcript: &str) -> bool {
    let mut found = false;
    for line in transcript.lines() {
        let Some(verdict) =
            boot_ladder::verdict::ParsedVerdict::find_in(serial_console::HEADS, line)
        else {
            continue;
        };
        found = true;
        let verdict = match verdict {
            Ok(verdict) => verdict,
            Err(why) => {
                eprintln!(
                    "{who}: the self-test verdict does not parse ({why}): {}",
                    line.trim()
                );
                return false;
            }
        };
        if !verdict.has_known_total() {
            eprintln!(
                "{who}: the self-test verdict names no known total: {}",
                line.trim()
            );
            return false;
        }
        if verdict.is_red() {
            let names = verdict.failed_names().collect::<Vec<_>>().join(" ");
            eprintln!("{who}: the self-test verdict is red: {names}");
            return false;
        }
    }
    found
}

/// The checks `self_test_injection` fails, one in each half of the self-test:
/// `kernel/src/self_test.rs`'s `exceptions` and `components/src/boot_self_test.rs`'s `userspace`.
const INJECTED_CHECKS: [&str; 2] = ["exceptions", "userspace"];

/// **The leg's verdict**: green climbed to the prompt with the verdict printed and nothing failed,
/// and an injected run must come back red instead, naming both injected checks. A failure says
/// which, and where the log is.
fn boot_check_verdict(
    session: &serial_console::watch::Session,
    arch: &str,
    inject: bool,
    log_path: &str,
) -> bool {
    use serial_console::progress::{Failure, Stage};
    use serial_console::watch::Outcome;

    // Red names one injected check from each half: `exceptions` from the kernel and `userspace`
    // from `boot_self_test`, so an injected run proves the verdict reads both.
    let red = matches!(
        &session.outcome,
        Outcome::Announced(Failure::SelfTestFailed(names))
            if INJECTED_CHECKS.iter().all(|check| names.split_whitespace().any(|n| n == *check))
    );
    // `>= Stage::ShellBanner` rather than `== `: the rungs are ordered, so a boot that went further
    // still climbed past this one, and an architecture that grows a rung above the prompt should
    // not turn this gate red on the day it lands. The verdict prints after the tour, from the
    // hand-over, so reaching the prompt does not say it printed; its line is required by name.
    let green = matches!(session.outcome, Outcome::Reached(_))
        && session.progress.reached() >= Stage::ShellBanner
        && session.progress.self_test_line().is_some()
        && session.progress.failure().is_none();

    let pass = if inject { red } else { green };
    if !pass {
        eprintln!();
        if inject {
            eprintln!(
                "boot-check ({arch}): FAILED. A kernel built with `--features self_test_injection` \
                 must print a RED verdict naming `exceptions` and `userspace`, one from each half, \
                 and this run did not, so the gate cannot see a failing self-test and is not \
                 gating anything. This is the defect milestone 268 (every architecture boots the \
                 same way)'s block predicted: a verdict nobody reads."
            );
        } else {
            eprintln!(
                "boot-check ({arch}): FAILED. The default boot did not climb the ladder to a \
                 `swish` prompt with a green self-test verdict on the way. The log is the \
                 diagnosis, and the rung named above says where it stopped: `nife machine:` says \
                 how far discovery got, `nife self-test:` names whatever did not pass, and a boot \
                 that reached the verdict and no further did not get userspace up."
            );
        }
        eprintln!("boot-check ({arch}): log at {log_path}");
    }
    pass
}

#[cfg(test)]
mod tests {
    use super::*;

    const N: usize = boot_ladder::verdict::SELF_TEST_CHECK_COUNT;

    fn head() -> String {
        serial_console::HEADS.self_test().to_string()
    }

    #[test]
    fn a_green_verdict_is_accepted() {
        let transcript = format!("nife boots\n{}v1 {N} of {N} passed\n$ ", head());
        assert!(self_test_verdict_is_green("test", &transcript));
    }

    #[test]
    fn a_green_verdict_with_an_absent_check_is_accepted() {
        let transcript = format!("{}v1 {} of {N} passed, 1 absent: clock\n", head(), N - 1);
        assert!(self_test_verdict_is_green("test", &transcript));
    }

    #[test]
    fn a_red_verdict_is_refused() {
        let transcript = format!("{}v1 {} of {N} passed, 1 FAILED: timer\n", head(), N - 1);
        assert!(!self_test_verdict_is_green("test", &transcript));
    }

    #[test]
    fn a_verdict_with_an_unknown_total_is_refused() {
        let transcript = format!("{}v1 1 of 1 passed\n", head());
        assert!(!self_test_verdict_is_green("test", &transcript));
    }

    #[test]
    fn a_damaged_verdict_tail_is_refused() {
        let transcript = format!("{}v1 {N} of {N} pas\n", head());
        assert!(!self_test_verdict_is_green("test", &transcript));
    }

    #[test]
    fn a_transcript_with_no_verdict_line_is_refused() {
        assert!(!self_test_verdict_is_green("test", "nife boots\n$ \n"));
    }

    #[test]
    fn a_green_and_a_red_verdict_together_are_refused() {
        let transcript = format!(
            "{}v1 {N} of {N} passed\n{}v1 {} of {N} passed, 1 FAILED: timer\n",
            head(),
            head(),
            N - 1
        );
        assert!(!self_test_verdict_is_green("test", &transcript));
    }
}
