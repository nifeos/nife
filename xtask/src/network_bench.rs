//! **Milestone 494 (a driver for the network card a PC actually has)'s bench boot, rehearsed**
//! (nifeos/record:notes/e1000e.md).
//!
//! `cargo xtask network-bench` builds the `network_bench` kernel in release, stages it behind the
//! UEFI loader at `target/esp-network-bench` for a stick, and boots it once under OVMF with
//! `-device intel-iommu` and QEMU's `e1000e`, where the peer is helpers/network-bench-peer behind a
//! slirp `guestfwd`. The rehearsal must print a lease in slirp's network, the full 8 MiB, the
//! preflight before the verdict, the idle window with the peer still connected and no yield or
//! sleep in it, and `verdict LEASED-AND-MEASURED`; anything else fails the command. **The rate it prints is QEMU's and means nothing about a NIC.**

//! # Flags
//!
//! `--stage-only` builds and stages without booting, the night-of use. `--peer a.b.c.d:port` bakes
//! the local area network peer into the image (it has no other way to learn one); without it the
//! rehearsal's `10.0.2.9:9494` is used, which on a real local area network reaches nothing.
//! `--speed 100` or `--speed 10` builds an image whose I219 advertises that speed alone
//! (`NIFE_NETWORK_BENCH_SPEED`); without it every speed is advertised. QEMU's 82574L never reads
//! it, so like `--peer` it needs `--stage-only`.
//! `--debug` builds the debug profile. `--debug-userspace` builds the archive debug under a release
//! kernel, the pairing `script/board-image` ships to radon (milestone 797 (release userspace in
//! board images)), so the rehearsal's `receive` line shows the cost radon's programs pay
//! (nifeos/record:notes/designware-ethernet/the-receive-rate.md). `--interrupt-probe` adds the
//! kernel's `e1000e_interrupt_probe` feature, which routes the NIC by plain MSI and prints three
//! `network-bench: answer` lines for the cause-register fork of milestone 1181 (the `e1000e` driver
//! waits on a receive interrupt instead of polling); the rehearsal then requires all three (`kernel/src/e1000e_interrupt_probe.rs`). Names provisional.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::archive::has_initial_ramdisk_x86;
use crate::host::workspace_root;
use crate::uefi::uefi_stage;
use crate::{RELEASE, X86_TARGET, cargo_profiled, profile_dir};

/// slirp's address for the rehearsal peer (helpers/qemu-uefi-x86_64.sh's `guestfwd`).
const REHEARSAL_PEER: &str = "10.0.2.9:9494";

/// What the rehearsal's transcript must contain.
const WANT: &[&str] = &[
    "network-bench: autoneg   : advertising every speed",
    "network-bench: nic       : 8086:10d3 82574L (QEMU's e1000e), link up, mac 52:54:00:e1:00:0e",
    "network-bench: preflight dmar scope : PASS",
    "network-bench: dhcp      : leased 10.0.2.15",
    "network-bench: transfer  : 8388608 bytes",
    "network-bench: verdict LEASED-AND-MEASURED",
    // Milestone 1181 (the `e1000e` driver waits on a receive interrupt instead of polling)'s idle
    // window: the peer kept the connection open, and the stack neither yielded nor slept in it.
    "frames, the peer still connected",
    "network-bench: idle yield: none",
    "network-bench: idle sleep: none",
    "network-bench: idle woken: ",
    "network-bench: idle asked: ",
];

/// What the rehearsal's transcript must also contain under `--interrupt-probe`: one line per
/// question, whatever it answers, since QEMU's answers are not the NIC's.
const WANT_INTERRUPT_PROBE: &[&str] = &[
    "network-bench: answer    : a latched cause holds back the next MSI until ICR is read: ",
    "network-bench: answer    : one ICR read clears every cause, LSC included: ",
    "network-bench: answer    : the function offers ",
];

fn esp_dir() -> std::path::PathBuf {
    workspace_root().join("target/esp-network-bench")
}

pub(crate) fn network_bench() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(2).collect();
    let mut stage_only = false;
    let mut debug = false;
    let mut debug_userspace = false;
    let mut interrupt_probe = false;
    let mut peer: Option<String> = None;
    let mut speed: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--stage-only" => stage_only = true,
            "--debug" => debug = true,
            "--debug-userspace" => debug_userspace = true,
            "--interrupt-probe" => interrupt_probe = true,
            "--peer" if i + 1 < args.len() => {
                peer = Some(args[i + 1].clone());
                i += 1;
            }
            "--speed" if i + 1 < args.len() && matches!(args[i + 1].as_str(), "100" | "10") => {
                speed = Some(args[i + 1].clone());
                i += 1;
            }
            other => {
                eprintln!("network-bench: unknown argument {other}");
                eprintln!(
                    "usage: cargo xtask network-bench [--stage-only] [--debug] [--debug-userspace] \
                     [--interrupt-probe] [--peer a.b.c.d:port] [--speed 100|10]"
                );
                return ExitCode::from(4);
            }
        }
        i += 1;
    }
    if peer.is_some() && !stage_only {
        eprintln!(
            "network-bench: --peer names a local area network host the rehearsal cannot reach; use \
             it with --stage-only"
        );
        return ExitCode::from(4);
    }
    if speed.is_some() && !stage_only {
        eprintln!(
            "network-bench: --speed sets an I219's advertisement, which QEMU's 82574L never reads; \
             use it with --stage-only"
        );
        return ExitCode::from(4);
    }
    let peer = peer.unwrap_or_else(|| REHEARSAL_PEER.to_owned());

    // The archive first and then the kernel, for the measured-boot order `uefi::uefi_kernel`
    // documents. The peer reaches the kernel as `option_env!`, which cargo tracks, so a different
    // peer rebuilds it.
    RELEASE.store(!(debug || debug_userspace), Ordering::Relaxed);
    // SAFETY: xtask is single-threaded here; nothing else reads the environment concurrently.
    unsafe { std::env::set_var("NIFE_NETWORK_BENCH_PEER", &peer) };
    // Removed when not asked for, so a variable left in the shell cannot stage a slower image
    // than the command line says.
    match &speed {
        // SAFETY: as above.
        Some(s) => unsafe { std::env::set_var("NIFE_NETWORK_BENCH_SPEED", s) },
        // SAFETY: as above.
        None => unsafe { std::env::remove_var("NIFE_NETWORK_BENCH_SPEED") },
    }
    let archived = has_initial_ramdisk_x86();
    RELEASE.store(!debug, Ordering::Relaxed);
    let features = if interrupt_probe {
        "network_bench,e1000e_interrupt_probe"
    } else {
        "network_bench"
    };
    if !archived
        || !cargo_profiled(&[
            "build",
            "-p",
            "kernel",
            "--features",
            features,
            "--target",
            X86_TARGET,
        ])
    {
        return ExitCode::from(4);
    }
    let kernel = workspace_root()
        .join(format!("target/{X86_TARGET}/{}/kernel", profile_dir()))
        .display()
        .to_string();
    if !uefi_stage(
        &kernel,
        &esp_dir(),
        "the loader, the network_bench kernel and the archive",
        false,
    ) {
        return ExitCode::from(4);
    }
    eprintln!(
        "network-bench: staged for peer {peer}, advertising {}",
        speed.map_or("every speed".to_owned(), |s| format!("{s} Mbit/s only"))
    );
    if stage_only {
        return ExitCode::SUCCESS;
    }
    if rehearse(interrupt_probe) {
        eprintln!("network-bench: the rehearsal produced its verdict (QEMU's rate, not a NIC's)");
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn rehearse(interrupt_probe: bool) -> bool {
    let log_path = workspace_root().join("target/network-bench.log");
    let Ok(mut log) = std::fs::File::create(&log_path) else {
        eprintln!("network-bench: cannot write {}", log_path.display());
        return false;
    };
    let mut child = match Command::new("helpers/qemu-uefi-x86_64.sh")
        .arg(esp_dir())
        .current_dir(workspace_root())
        .env("NIFE_UEFI_TIMEOUT", "300")
        .env_remove("NIFE_DISK")
        .env_remove("NIFE_NVME")
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("network-bench: cannot start the OVMF runner: {e}");
            return false;
        }
    };
    let pid = child.id();
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        return false;
    };

    // Read until the kernel says it is done, then stop the machine: it halts rather than exiting.
    let started = Instant::now();
    let mut transcript = String::new();
    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        let _ = writeln!(log, "{line}");
        if line.starts_with("network-bench:") || line.contains("vt-d") {
            println!("{line}");
        }
        transcript.push_str(&line);
        transcript.push('\n');
        if line.starts_with("network-bench: done") || started.elapsed() > Duration::from_secs(300) {
            break;
        }
    }
    // The runner wraps QEMU, so its children go first and then it; `disk_throughput::run_case`
    // has the reasoning, including why the children are waited for.
    let children: Vec<String> = Command::new("pgrep")
        .args(["-P", &pid.to_string()])
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .split_whitespace()
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let _ = Command::new("pkill")
        .args(["-9", "-P", &pid.to_string()])
        .status();
    let _ = child.kill();
    let _ = child.wait();
    let gone_by = Instant::now() + Duration::from_secs(10);
    while Instant::now() < gone_by
        && children.iter().any(|c| {
            Command::new("kill")
                .args(["-0", c])
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        })
    {
        std::thread::sleep(Duration::from_millis(100));
    }

    let ok = transcript_is_right(&transcript, interrupt_probe);
    eprintln!(
        "network-bench: {} (log {})",
        if ok { "as expected" } else { "WRONG" },
        log_path.display()
    );
    ok
}

/// Whether the rehearsal's `transcript` holds every [`WANT`] line (and under `--interrupt-probe`
/// every [`WANT_INTERRUPT_PROBE`] line), frames both ways, and one verdict after the preflight.
/// Prints what is missing.
fn transcript_is_right(transcript: &str, interrupt_probe: bool) -> bool {
    let mut ok = true;
    let probe_wants = if interrupt_probe {
        WANT_INTERRUPT_PROBE
    } else {
        &[]
    };
    for want in WANT.iter().chain(probe_wants) {
        if !transcript.contains(want) {
            eprintln!("network-bench: the transcript is missing {want:?}");
            ok = false;
        }
    }
    if !frames_passed_both_ways(transcript) {
        eprintln!(
            "network-bench: want a `frames` line after the transfer with good frames received and \
             transmitted"
        );
        ok = false;
    }
    let verdict_at = transcript.find("network-bench: verdict ");
    let preflight_at = transcript.find("network-bench: preflight");
    if transcript.matches("network-bench: verdict ").count() != 1
        || preflight_at.is_none()
        || verdict_at < preflight_at
    {
        eprintln!("network-bench: want exactly one verdict line, after the preflight");
        ok = false;
    }
    ok
}

/// Whether the `frames` line after the transfer counts at least one good frame received and one
/// transmitted, from the device's own counters, which QEMU's `e1000e` emulates.
fn frames_passed_both_ways(transcript: &str) -> bool {
    let Some(line) = transcript
        .lines()
        .find(|l| l.starts_with("network-bench: frames    : after the transfer,"))
    else {
        return false;
    };
    let count_after = |word: &str| -> Option<u64> {
        let (_, tail) = line.split_once(word)?;
        tail.split_whitespace().next()?.parse().ok()
    };
    matches!(
        (count_after(" received "), count_after(" transmitted ")),
        (Some(r), Some(t)) if r > 0 && t > 0
    )
}
