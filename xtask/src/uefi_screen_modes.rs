//! **The screen handover at the modes a real monitor reports.**
//!
//! Name: provisional (lane lane/surface-map-budget, 2026-10-21 UTC).
//!
//! [`crate::uefi::uefi_boot`]'s tour runs at OVMF's 1280x800, and the handover's aperture,
//! surface and per-page mapping records all scale with the screen: a budget that leaves the surface
//! out fits there and panics at 1920x1080, xenon's HDMI panel. So the gate boots the same image at
//! each mode in [`MODES`] and asks the serial wire whether both halves came up and the shell
//! answered. Serial only: the tour's decoder is laid out for 1280x800, and what breaks here breaks
//! before a pixel of the terminal is drawn.

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::host::workspace_root;

/// One mode the gate boots, and the lines the kernel prints when the handover worked there.
struct Mode {
    /// The `VGA` device's preferred size, which OVMF's `QemuVideoDxe` reads from the EDID and
    /// offers as the GOP mode the loader takes.
    width: u32,
    height: u32,
    /// Every line the transcript must hold: the kernel's own report of what the driver serves.
    wanted: &'static [&'static str],
}

/// **xenon's two panels, and the mode the cell budget cuts.** 1920x1080 and 3840x2160 are covered
/// whole by the same 137x41 terminal, the larger through an aperture four times the pages.
/// 2560x1440 takes the largest surface of the three, and `video_terminal::MAXIMUM_CELLS` stops it
/// three text rows short.
const MODES: [Mode; 3] = [
    Mode {
        width: 1920,
        height: 1080,
        wanted: &[
            "1920x1080 pixels of it at scale 1 served by framebuffer_driver, a 137x41 terminal on it",
        ],
    },
    Mode {
        width: 2560,
        height: 1440,
        wanted: &[
            "2560x1352 pixels of it at scale 1 served by framebuffer_driver, a 182x52 terminal on it",
        ],
    },
    Mode {
        width: 3840,
        height: 2160,
        wanted: &[
            "3840x2160 pixels of it at scale 2 served by framebuffer_driver, a 137x41 terminal on it",
        ],
    },
];

/// What QEMU's `VGA` needs to offer 3840x2160. Its default 16 MiB of video memory is less than the
/// mode's 32 MiB, and at its default refresh rate the mode's pixel clock does not fit an EDID
/// timing descriptor, so OVMF never sees the mode and falls back to 1280x800.
const VGA_FOR_LARGE_MODES: &str = "vgamem_mb=64,refresh_rate=30000";

use crate::install::SHELL_UP;

/// How long one mode may take to reach the shell. A release boot under TCG reaches it in well
/// under this; the bound is for a hang, which a panic is not (the panic line ends the wait).
const MODE_DEADLINE: Duration = Duration::from_secs(150);

/// Boot `esp` at every [`MODES`] entry. False after naming each mode that failed.
pub(crate) fn every_mode_hands_the_screen_over(esp: &std::path::Path) -> bool {
    let mut ok = true;
    for mode in &MODES {
        ok &= mode_hands_the_screen_over(esp, mode);
    }
    ok
}

fn mode_hands_the_screen_over(esp: &std::path::Path, mode: &Mode) -> bool {
    let name = format!("{}x{}", mode.width, mode.height);
    eprintln!();
    eprintln!("--- the screen handover at {name}, x86_64 (QEMU q35 + OVMF) ---");
    let Some(transcript) = boot_until_the_shell(esp, mode) else {
        return false;
    };
    let mut ok = true;
    for wanted in mode.wanted.iter().chain([&SHELL_UP.as_str()]) {
        if !transcript.contains(wanted) {
            eprintln!("uefi-boot: at {name} the boot transcript is missing {wanted:?}");
            ok = false;
        }
    }
    ok &= !crate::uefi::screen_was_distrusted(&transcript);
    if !transcript.contains(&serial_console::HEADS.self_test().to_string()) {
        eprintln!(
            "uefi-boot: at {name} the boot transcript is missing the self-test verdict head {:?}",
            serial_console::HEADS.self_test().to_string()
        );
    }
    ok &= transcript.contains(&serial_console::HEADS.self_test().to_string());
    ok &= crate::boot_check::self_test_verdict_is_green(
        &format!("uefi-boot: at {name}"),
        &transcript,
    );
    if let Some(panic) = transcript.lines().find(|l| l.contains("[PANIC]")) {
        eprintln!("uefi-boot: at {name} the kernel panicked: {panic}");
        ok = false;
    }
    if ok {
        eprintln!("uefi-boot: at {name} the screen was handed over and the shell came up");
    } else {
        print!("{transcript}");
    }
    ok
}

/// **A screen whose tail is not memory is used up to it**: boot `kernel` directly, with a `screen=`
/// token 8 rows taller than the 16 MiB a `VGA` device has, and read the kernel's own report. The
/// token is the runner's, so nothing in the kernel exists for this check.
///
/// The base is where `SeaBIOS` puts the device's memory on this machine. Were it to move, the first
/// page would fail to read back and this would fail on the line it wants.
///
/// Name: provisional (lane `screen-readback-clip`).
pub(crate) fn a_lost_tail_is_left_off(kernel: &str) -> bool {
    const WANTED: [&str; 2] = [
        "1100 rows, using 1092: writes past byte 0x1000000 do not read back",
        "3840x1092 bgrx at 0xfd000000, 137x34 cells (boot cmdline)",
    ];
    eprintln!();
    eprintln!("--- a screen with a lost tail, x86_64 (QEMU q35, direct boot) ---");
    let mut command = Command::new("helpers/qemu-bounded.sh");
    // The addresses past the screen must decode to nothing. `cargo xtask test` sets variables that
    // add devices, and firmware puts their registers there, where a probe word reads back.
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("NIFE_") {
            command.env_remove(name);
        }
    }
    let child = command
        .args(["60", "helpers/qemu-runner-x86_64.sh", kernel])
        .args(["-vga", "none", "-device", "VGA,vgamem_mb=16"])
        .args(["-append", "screen=0xfd000000,3840,1100,15360,bgrx"])
        .current_dir(workspace_root())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            eprintln!("uefi-boot: failed to run helpers/qemu-runner-x86_64.sh: {e}");
            return false;
        }
    };
    let (stdout, stderr, so_far) = crate::uefi::collect_uefi_streams(&mut child);
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        let text = so_far.lock().map(|t| t.clone()).unwrap_or_default();
        // The second line is printed whether or not anything was clipped, so it ends the wait.
        if text.contains("cells (boot cmdline)") || text.contains("[PANIC]") {
            break;
        }
        if !matches!(child.try_wait(), Ok(None)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status();
    let _ = child.wait();
    let transcript = stdout.join().unwrap_or_default() + &stderr.join().unwrap_or_default();
    let mut ok = true;
    for wanted in WANTED {
        if !transcript.contains(wanted) {
            eprintln!("uefi-boot: with a lost tail the transcript is missing {wanted:?}");
            ok = false;
        }
    }
    if ok {
        eprintln!("uefi-boot: {}", WANTED[0]);
    } else {
        print!("{transcript}");
    }
    ok
}

/// Boot `esp` with the screen at `mode`, and return the serial transcript once the shell is up,
/// the kernel has panicked, or [`MODE_DEADLINE`] has passed. `None` after saying why it did not
/// start.
fn boot_until_the_shell(esp: &std::path::Path, mode: &Mode) -> Option<String> {
    let vars = workspace_root().join(format!(
        "target/ovmf-vars-{}x{}.fd",
        mode.width, mode.height
    ));
    let mut child = match Command::new("helpers/qemu-uefi-x86_64.sh")
        .arg(esp)
        .args(["-vga", "none", "-device"])
        .arg(format!(
            "VGA,xres={},yres={},{VGA_FOR_LARGE_MODES}",
            mode.width, mode.height
        ))
        .current_dir(workspace_root())
        // Its own variable store, so a mode's NVRAM never decides another boot's resolution.
        .env("NIFE_OVMF_VARS_OUT", &vars)
        .env("NIFE_UEFI_TIMEOUT", MODE_DEADLINE.as_secs().to_string())
        // The bare firmware machine, for the reason `start_uefi_screen_boot` removes these.
        .env_remove("NIFE_DISK")
        .env_remove("NIFE_NVME")
        .env_remove("NIFE_GPU")
        .env_remove("NIFE_GPU_MON")
        .env_remove("NIFE_KEYBOARD")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("uefi-boot: failed to run helpers/qemu-uefi-x86_64.sh: {e}");
            return None;
        }
    };
    let (stdout, stderr, so_far) = crate::uefi::collect_uefi_streams(&mut child);
    let mut serial = child.stdin.take().expect("piped stdin");
    let deadline = Instant::now() + MODE_DEADLINE;
    let mut released = false;
    while Instant::now() < deadline {
        let text = so_far.lock().map(|t| t.clone()).unwrap_or_default();
        // The gate's loader holds the screen for the tour's dump until a byte arrives on COM1;
        // nothing reads the screen here, so release it at once.
        if !released && serial_console::HEADS.screen_held().is_in(&text) {
            released = serial
                .write_all(b"\n")
                .and_then(|()| serial.flush())
                .is_ok();
        }
        if text.contains(SHELL_UP.as_str()) || text.contains("[PANIC]") {
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    // SIGTERM to the wrapper, which `qemu-bounded.sh` forwards to QEMU, as `uefi_boot_staged` does.
    let _ = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status();
    let _ = child.wait();
    let _ = std::fs::remove_file(&vars);
    Some(stdout.join().unwrap_or_default() + &stderr.join().unwrap_or_default())
}
