//! **The boot tour read back off a `ramfb`**, milestone 243 (a machine with no serial port), on the
//! two architectures whose firmware never lights a screen.
//!
//! [`crate::uefi`]'s `uefi_boot` twin, and deliberately the same shape: a QEMU monitor on a unix
//! socket, a poller asking it for a screendump, and `serial_console::screen` turning the picture
//! back into text. Here the kernel allocates the framebuffer and tells the emulator about it over
//! `fw_cfg` (`kernel/src/screen.rs`). See nifeos/record:notes/serial-less-output/ramfb.md.
//!
//! *Module and subcommand names provisional (AGENTS.md: calef names these).*

use std::path::PathBuf;
use std::process::Command;

use crate::archive::{
    has_initial_ramdisk_riscv64, initial_ramdisk_path, riscv64_initial_ramdisk_path,
};
use crate::disk::{file_servers_build, make_file_disk, mkdisk};
use crate::host::{cargo, workspace_root};
use crate::scanout::screendump;
use crate::{RISCV64_TARGET, TARGET, profile_dir};

/// How long the watcher polls before giving up. Generous, because this is a TCG boot of a debug
/// kernel and the riscv64 leg is the slower of the two. The watch ends the moment the screen
/// answers or the machine exits, so the bound is only ever paid by a failure.
const WATCH_SECONDS: u64 = 300;

/// How long the serial line may go without growing, once the screen has shown the marker, before
/// the wait ends. Growth resets the window, so a slow serial line that keeps arriving is waited for
/// beyond 120 s on a loaded machine, while a serial line that never prints anything ends the wait
/// after 120 s. Nothing here bounds a serial line that grows forever without the marker, and no
/// caller in xtask does: a CI job's time limit ends that run, or a person does.
///
/// Name: provisional. Considered `SERIAL_GRACE_SECONDS`, which named a fixed window rather than one
/// growth resets.
const SERIAL_IDLE_SECONDS: u64 = 120;

/// [`screen_boot`] on its own: build what `script/test` has built by the time it gets there, then
/// boot.
///
/// The runner refuses to start without the disk images, and a machine with disks whose archive has
/// no `ext4_server_program` never prints the self-test's verdict on the serial line. Not inside
/// [`screen_boot`], because the suite reads the images back after it (`images_after_the_run`) and
/// a fresh image would hide what the guest wrote.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/screen-boot-prerequisites.
pub(crate) fn lone_screen_boot_passes(arch: &str) -> bool {
    let target = match arch {
        "aarch64" => TARGET,
        "riscv64" => RISCV64_TARGET,
        // `screen_boot` refuses any other by name.
        _ => return screen_boot(arch),
    };
    file_servers_build(target) && mkdisk() && make_file_disk() && screen_boot(arch)
}

/// Boot one of the two board architectures, `arch`, with a `ramfb` and read the tour back off it.
///
/// Returns true when the verdict's head (`boot_ladder::Heads::self_test`) was decoded off the screen glyph by glyph and the
/// serial line carried it too. The UART transcript alone is identical with the screen black, so
/// the screen read is the claim: the `fw_cfg` conversation, the address the kernel handed over, the
/// byte order, the stride and the font. The serial self-test verdict must be green as well as
/// present. The machine has no virtio-gpu, because `screendump` with no
/// device argument writes console 0 and a boot with both would photograph whichever console QEMU
/// ordered first. The boot is stopped once the screen has answered and the serial line has caught
/// up; the kernel never exits on its own. See nifeos/record:notes/serial-less-output/ramfb.md.
pub(crate) fn screen_boot(arch: &str) -> bool {
    let Some((runner, elf, archive)) = build_screen_leg(arch) else {
        return false;
    };

    eprintln!();
    eprintln!("--- the boot tour on a screen, {arch} (QEMU virt + ramfb) ---");

    // In /tmp rather than under target/, because a unix socket path is capped at 104 bytes by the
    // OS and a worktree checkout plus `target/` gets close. Same reason `gpu_mon_socket` does it.
    let sock = format!("/tmp/nife-ramfb-{arch}-{}.sock", std::process::id());
    let shot = PathBuf::from(format!("/tmp/nife-ramfb-{arch}-{}.ppm", std::process::id()));
    let _ = std::fs::remove_file(&sock);
    let _ = std::fs::remove_file(&shot);

    // QEMU puts riscv64's device tree at the top of RAM, so 2 GiB puts it just under 4 GiB, where
    // U-Boot puts it on a JH7110. The later `-m` wins over the runner's.
    let memory: &[&str] = if arch == "riscv64" {
        &["-m", "2G"]
    } else {
        &[]
    };
    let Some(mut child) = start_ramfb_boot(runner, arch, &elf, &sock, &archive, memory) else {
        return false;
    };
    // Each stream is read into a buffer the watch below can look at while QEMU still runs.
    let collect = |mut from: Box<dyn std::io::Read + Send>| {
        let bytes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let into = std::sync::Arc::clone(&bytes);
        let reader = std::thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            while let Ok(n @ 1..) = std::io::Read::read(&mut from, &mut chunk) {
                into.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .extend_from_slice(&chunk[..n]);
            }
        });
        (bytes, reader)
    };
    let (stdout, stdout_reader) = collect(Box::new(child.stdout.take().expect("piped stdout")));
    let (stderr, stderr_reader) = collect(Box::new(child.stderr.take().expect("piped stderr")));
    let read_so_far = || {
        let text = |b: &std::sync::Mutex<Vec<u8>>| {
            String::from_utf8_lossy(&b.lock().unwrap_or_else(|e| e.into_inner())).into_owned()
        };
        format!("{}{}", text(&stderr), text(&stdout))
    };

    let seen = watch(&sock, &shot, || matches!(child.try_wait(), Ok(None)));

    // The screen can answer before the serial line does: the kernel paints the self-test's verdict
    // as soon as the program is done, and the progenitor prints the program's transcript to the
    // UART only later, before the prompt. So once the screen has the marker, wait for the serial
    // line to carry it too before stopping the machine; the wait ends when the serial line stops
    // growing for SERIAL_IDLE_SECONDS or the machine exits, not at a fixed total.
    if seen
        .as_deref()
        .is_some_and(|text| serial_console::HEADS.self_test().is_in(text))
    {
        let started = std::time::Instant::now();
        wait_until_serial_copy_has_arrived(
            read_so_far,
            || matches!(child.try_wait(), Ok(None)),
            || started.elapsed(),
            std::thread::sleep,
            std::time::Duration::from_secs(SERIAL_IDLE_SECONDS),
            std::time::Duration::from_millis(250),
        );
    }

    // Stop the machine rather than waiting out its own bound: the kernel never exits. Send the
    // signal only to a child that has not exited; the watch reaped one that had, and its pid may
    // since belong to another process.
    if matches!(child.try_wait(), Ok(None)) {
        let _ = Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status();
    }
    let _ = child.wait();
    let _ = stdout_reader.join();
    let _ = stderr_reader.join();
    let transcript = read_so_far();

    let mut ok = screen_showed_the_tour(seen.as_deref(), arch, &shot);
    ok &= serial_control_holds(&transcript, ok);
    // The verdict must be green and not merely present, or `script/test` exits 0 over a boot
    // that reported a failed self-test.
    ok &= crate::boot_check::self_test_verdict_is_green("screen-boot", &transcript);
    if arch == "riscv64" {
        ok &= device_tree_was_high(&transcript);
    }
    if arch == "aarch64" {
        ok &= aarch64_device_tree_was_split(&transcript);
    }
    let _ = std::fs::remove_file(&sock);
    if ok {
        let _ = std::fs::remove_file(&shot);
    }
    ok
}

/// **Build what `arch`'s screen leg boots**: its archive and its kernel. Returns the runner, the
/// kernel's path and the archive's, or `None` after saying why not.
fn build_screen_leg(arch: &str) -> Option<(&'static str, String, String)> {
    let (target, runner) = match arch {
        "aarch64" => (TARGET, "helpers/qemu-runner-aarch64.sh"),
        "riscv64" => (RISCV64_TARGET, "helpers/qemu-runner-riscv64.sh"),
        other => {
            eprintln!(
                "screen-boot: no ramfb leg for {other}; x86_64's screen is `cargo xtask uefi-boot`"
            );
            return None;
        }
    };
    let prepared = if arch == "aarch64" {
        crate::user()
    } else {
        has_initial_ramdisk_riscv64()
    };
    if !prepared || !cargo(&["build", "-p", "kernel", "--target", target]) {
        return None;
    }
    let elf = format!("target/{target}/{}/kernel", profile_dir());

    // The archive this architecture's kernel was measured against, named here because [`cargo`]
    // exports `NIFE_INITIAL_RAMDISK` pointing at the aarch64 one. Without the override a riscv64
    // kernel prints `MEASURED BOOT REFUSED`, or QEMU stops at `could not load ramdisk` where no
    // aarch64 archive was built.
    let archive = if arch == "riscv64" {
        riscv64_initial_ramdisk_path()
    } else {
        initial_ramdisk_path()
    };

    Some((runner, elf, archive))
}

/// Start the ramfb machine with its monitor on `sock`, its stdout and stderr piped. `None` after
/// saying why it did not start.
fn start_ramfb_boot(
    runner: &str,
    arch: &str,
    elf: &str,
    sock: &str,
    archive: &str,
    memory: &[&str],
) -> Option<std::process::Child> {
    let mut command = Command::new(runner);
    command.arg(elf).args(memory);
    // The aarch64 tree crosses the 3 GiB mark, where the boot map reaches it only because `boot.s`
    // maps both its blocks. The later `-m` wins over the runner's.
    if arch == "aarch64" {
        command.args(["-m", "3G"]).env("NIFE_SPLIT_TREE", "1");
    }
    match command
        .current_dir(workspace_root())
        .env("NIFE_SCREEN", "1")
        .env("NIFE_SCREEN_MON", sock)
        .env("NIFE_INITIAL_RAMDISK", archive)
        // The devices this boot must not have. The GPU and its monitor are the console-0 collision
        // above; the keyboard and the NVMe controller are suite devices that only lengthen a tour
        // nobody is reading here. Removed rather than simply not set, because `cargo` above and any
        // earlier `script/test` in the same shell set some of them in this process.
        .env_remove("NIFE_GPU")
        .env_remove("NIFE_GPU_MON")
        .env_remove("NIFE_KEYBOARD")
        .env_remove("NIFE_NVME")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
    {
        Ok(c) => Some(c),
        Err(e) => {
            eprintln!("screen-boot: failed to run {runner}: {e}");
            None
        }
    }
}

/// **What the screen showed**, reported: true only when the tour's marker was on it.
fn screen_showed_the_tour(seen: Option<&str>, arch: &str, shot: &std::path::Path) -> bool {
    let mut ok = true;
    match seen {
        Some(text) if serial_console::HEADS.self_test().is_in(text) => {
            let rows: Vec<&str> = text.lines().filter(|l| !l.is_empty()).collect();
            eprintln!(
                "screen-boot: read {} non-blank row(s) of the {arch} tour back off a ramfb, ending",
                rows.len(),
            );
            for line in rows.iter().rev().take(4).rev() {
                eprintln!("screen-boot:   | {line}");
            }
        }
        Some(text) => {
            eprintln!(
                "screen-boot: the screen never showed `{}`. Last screen read ({}):",
                serial_console::HEADS.self_test(),
                shot.display()
            );
            for line in text.lines().filter(|l| !l.is_empty()) {
                eprintln!("screen-boot:   | {line}");
            }
            ok = false;
        }
        None => {
            eprintln!(
                "screen-boot: nothing decodable was ever on the screen (did QEMU get a ramfb and a monitor?)"
            );
            ok = false;
        }
    }
    ok
}

/// Wait for the serial line to carry the marker the screen already showed.
///
/// The closures and durations are injected so the wait has no clock of its own in the tests. The
/// wait returns `true` when the transcript carries the marker, and `false` when the line has been
/// quiet for `quiet` or the machine has exited.
///
/// Name: provisional. Refused `wait_for_serial_marker`, because the wait also ends on silence or an
/// exit, and `wait_for_the_serial_copy`, because the naming gate reads it as a question.
fn wait_until_serial_copy_has_arrived(
    transcript: impl Fn() -> String,
    mut still_running: impl FnMut() -> bool,
    elapsed: impl Fn() -> std::time::Duration,
    mut sleep: impl FnMut(std::time::Duration),
    quiet: std::time::Duration,
    poll: std::time::Duration,
) -> bool {
    let mut last_len = 0usize;
    let mut last_growth = elapsed();
    loop {
        let text = transcript();
        if text
            .split_inclusive('\n')
            .any(|line| line.ends_with('\n') && serial_console::HEADS.self_test().is_in(line))
        {
            return true;
        }
        if text.len() > last_len {
            last_len = text.len();
            last_growth = elapsed();
        }
        if elapsed().saturating_sub(last_growth) >= quiet {
            return false;
        }
        if !still_running() {
            return false;
        }
        sleep(poll);
    }
}

/// The line [`serial_control_holds`] prints when the serial line did not carry the marker.
///
/// Name: provisional. Refused `serial_failure_message`, because it names a failure rather than
/// what is missing, the serial copy.
fn serial_missing_message(screen_ok: bool) -> &'static str {
    if screen_ok {
        "screen-boot: the screen carried the marker but the serial copy did not arrive in time"
    } else {
        "screen-boot: the tour never reached the SERIAL line either, so this is a boot failure and not a screen one"
    }
}

/// **The serial line, as the control**: false when the serial line did not carry the marker. When
/// the screen carried the marker, a missing serial marker is a serial copy that did not arrive in
/// time; a marker missing from both is a boot failure. When anything has failed (the screen, per
/// `screen_ok`, or this), the transcript's tail is printed.
fn serial_control_holds(transcript: &str, screen_ok: bool) -> bool {
    let serial_ok = serial_console::HEADS.self_test().is_in(transcript);
    // The serial line is the control: the same marker on the channel the screen replaces separates
    // "the screen mechanism is broken" from "the machine did not boot".
    if !serial_ok {
        eprintln!("{}", serial_missing_message(screen_ok));
    }
    if !screen_ok || !serial_ok {
        let tail: Vec<&str> = transcript.lines().collect();
        for line in tail.iter().rev().take(20).rev() {
            eprintln!("screen-boot:   serial | {line}");
        }
    }
    serial_ok
}

/// **The riscv64 boot's device tree was above 3 GiB**, read off the address the kernel printed.
/// Without this, a QEMU that placed the tree lower would leave the boot green and proving nothing
/// about whether `boot.s` maps the tree.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/riscv-boot-map-reach.
fn device_tree_was_high(transcript: &str) -> bool {
    let at = transcript
        .lines()
        .find_map(|line| line.trim().strip_prefix("device tree : 0x"))
        .and_then(|hex| u64::from_str_radix(hex.trim(), 16).ok());
    match at {
        Some(address) if address >= 3 << 30 => true,
        Some(address) => {
            eprintln!(
                "screen-boot: the riscv64 device tree was at {address:#x}, below 3 GiB, so this \
                 boot did not test a tree above it; QEMU's placement changed"
            );
            false
        }
        None => {
            eprintln!("screen-boot: the riscv64 boot never printed its device tree's address");
            false
        }
    }
}

/// Where the aarch64 runner's `NIFE_SPLIT_TREE` puts the device tree: across the 3 GiB mark.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/aarch64-boot-map-reach.
const SPLIT_TREE: u64 = 0xbfff_f000;

/// **The aarch64 boot's device tree was at [`SPLIT_TREE`]**, read off the address the kernel printed.
/// Without this, a QEMU that placed the tree lower would leave the boot green and proving nothing
/// about how far the boot map reaches.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/aarch64-boot-map-reach.
fn aarch64_device_tree_was_split(transcript: &str) -> bool {
    let at = transcript
        .lines()
        .find_map(|line| line.trim().strip_prefix("firmware handoff: 0x"))
        .and_then(|rest| u64::from_str_radix(rest.split_whitespace().next()?, 16).ok());
    match at {
        Some(SPLIT_TREE) => true,
        Some(address) => {
            eprintln!(
                "screen-boot: the aarch64 device tree was at {address:#x}, not {SPLIT_TREE:#x}, \
                 so this boot did not test a tree across two of the boot map's blocks"
            );
            false
        }
        None => {
            eprintln!("screen-boot: the aarch64 boot never printed its device tree's address");
            false
        }
    }
}

/// Poll the monitor for a screendump until the tour's marker is on the screen, or the machine has
/// exited, or the limit has elapsed. Returns the decoded screen that carried the marker, or the last
/// non-blank screen seen, or `None` when nothing ever decoded.
///
/// Name: provisional. Considered `watch_for_the_screen`, since the watch also ends when the machine
/// exits and when an answered monitor stops.
#[allow(clippy::too_many_arguments)] // the test passes the clock, the sleep and the machine's state
fn watch_the_screen(
    mut dump: impl FnMut() -> bool,
    mut decode: impl FnMut() -> Option<String>,
    mut still_running: impl FnMut() -> bool,
    elapsed: impl Fn() -> std::time::Duration,
    mut sleep: impl FnMut(std::time::Duration),
    limit: std::time::Duration,
    retry: std::time::Duration,
    poll: std::time::Duration,
) -> Option<String> {
    let mut answered = false;
    let mut last = String::new();
    while elapsed() < limit {
        if !still_running() {
            break;
        }
        if !dump() {
            // Once the monitor has answered and then stops, QEMU is gone and no later dump can be
            // better than the one already in hand.
            if answered {
                break;
            }
            sleep(retry);
            continue;
        }
        answered = true;
        if let Some(text) = decode() {
            if serial_console::HEADS.self_test().is_in(&text) {
                return Some(text);
            }
            if !text.trim().is_empty() {
                last = text;
            }
        }
        sleep(poll);
    }
    if last.is_empty() { None } else { Some(last) }
}

/// Poll the monitor for a screendump until the tour's marker is on the screen.
///
/// Returns the decoded screen that carried the marker, or the last non-blank one seen, or `None` if
/// nothing ever decoded. A dump that fails to decode is never fatal; the retry is the answer.
/// `screendump` waits for QEMU's answer, so the file is whole when it returns.
fn watch(
    sock: &str,
    shot: &std::path::Path,
    still_running: impl FnMut() -> bool,
) -> Option<String> {
    let started = std::time::Instant::now();
    watch_the_screen(
        || screendump(sock, shot),
        || {
            std::fs::read(shot)
                .ok()
                .and_then(|bytes| serial_console::screen::read(&bytes).ok())
        },
        still_running,
        || started.elapsed(),
        std::thread::sleep,
        std::time::Duration::from_secs(WATCH_SECONDS),
        std::time::Duration::from_millis(500),
        std::time::Duration::from_millis(250),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_serial_line_that_keeps_arriving_passes() {
        let clock = std::cell::Cell::new(std::time::Duration::ZERO);
        let transcript = std::cell::RefCell::new(String::new());
        let quiet = std::time::Duration::from_secs(SERIAL_IDLE_SECONDS);
        let poll = std::time::Duration::from_secs(10);
        let arrived = wait_until_serial_copy_has_arrived(
            || transcript.borrow().clone(),
            || true,
            || clock.get(),
            |step| {
                let now = clock.get() + step;
                clock.set(now);
                if now.as_secs() % 30 == 0 {
                    if now.as_secs() == 150 {
                        transcript
                            .borrow_mut()
                            .push_str(&serial_console::HEADS.self_test().to_string());
                        transcript.borrow_mut().push('\n');
                    } else {
                        transcript.borrow_mut().push('.');
                    }
                }
            },
            quiet,
            poll,
        );
        assert!(arrived);
        assert_eq!(clock.get(), std::time::Duration::from_secs(150));
    }

    #[test]
    fn a_silent_serial_line_ends_the_wait_without_the_marker() {
        let clock = std::cell::Cell::new(std::time::Duration::ZERO);
        let quiet = std::time::Duration::from_secs(SERIAL_IDLE_SECONDS);
        let poll = std::time::Duration::from_secs(10);
        let arrived = wait_until_serial_copy_has_arrived(
            String::new,
            || true,
            || clock.get(),
            |step| clock.set(clock.get() + step),
            quiet,
            poll,
        );
        assert!(!arrived);
        assert_eq!(clock.get(), std::time::Duration::from_secs(120));
    }

    #[test]
    fn half_a_verdict_line_does_not_end_the_wait() {
        let clock = std::cell::Cell::new(std::time::Duration::ZERO);
        let quiet = std::time::Duration::from_secs(SERIAL_IDLE_SECONDS);
        let poll = std::time::Duration::from_secs(10);
        let transcript = format!("{}v1 1", serial_console::HEADS.self_test());
        let arrived = wait_until_serial_copy_has_arrived(
            || transcript.clone(),
            || true,
            || clock.get(),
            |step| clock.set(clock.get() + step),
            quiet,
            poll,
        );
        assert!(!arrived);
        assert_eq!(
            clock.get(),
            std::time::Duration::from_secs(SERIAL_IDLE_SECONDS)
        );
    }

    #[test]
    fn a_missing_serial_copy_is_not_called_a_boot_failure() {
        let screen_only = serial_missing_message(true);
        assert!(screen_only.contains("serial copy did not arrive in time"));
        assert!(!screen_only.contains("boot failure"));
        assert_eq!(
            serial_missing_message(false),
            "screen-boot: the tour never reached the SERIAL line either, so this is a boot failure and not a screen one"
        );
        assert!(!serial_control_holds("", true));
    }

    #[test]
    fn a_serial_line_ends_the_wait_when_the_machine_exits() {
        let clock = std::cell::Cell::new(std::time::Duration::ZERO);
        let quiet = std::time::Duration::from_secs(SERIAL_IDLE_SECONDS);
        let poll = std::time::Duration::from_secs(10);
        let arrived = wait_until_serial_copy_has_arrived(
            String::new,
            || clock.get() < std::time::Duration::from_secs(20),
            || clock.get(),
            |step| clock.set(clock.get() + step),
            quiet,
            poll,
        );
        assert!(!arrived);
        assert_eq!(clock.get(), std::time::Duration::from_secs(20));
    }

    #[test]
    fn a_watch_ends_when_the_machine_exits() {
        let clock = std::cell::Cell::new(std::time::Duration::ZERO);
        let seen = watch_the_screen(
            || false,
            || None,
            || clock.get() < std::time::Duration::from_secs(20),
            || clock.get(),
            |step| clock.set(clock.get() + step),
            std::time::Duration::from_secs(WATCH_SECONDS),
            std::time::Duration::from_millis(500),
            std::time::Duration::from_millis(250),
        );
        assert_eq!(seen, None);
        assert_eq!(clock.get(), std::time::Duration::from_secs(20));
    }
}
