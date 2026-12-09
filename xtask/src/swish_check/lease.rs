//! **The lease boots** (milestone 1180 (the boot takes its DHCP lease when it comes)): a boot whose
//! NIC's frames are held reaches the prompt with no lease, a job typed then waits on the network,
//! and once the frames are released the lease is said after the prompt, the early job's call
//! completes and a later job resolves a name. Once per NIC route an architecture has: virtio-net,
//! which the progenitor builds `net_stack` on, and an `e1000e`, which the kernel builds it on.
//! `x86_64`'s runner has only the `e1000e`.
//!
//! Name: provisional, minted 2026-11-28 (UTC) by lane/1180-lease-when-it-comes.

use std::io::Write;

use super::*;

/// **Which NIC a lease boot's stack is built on.**
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/1180-lease-when-it-comes.
#[derive(Clone, Copy)]
enum BootNic {
    /// The virtio-net on the mmio bus, `net0`, which the progenitor builds the stack on.
    VirtualIoNet,
    /// The `e1000e`, which the kernel builds the stack on: `net0` on `x86_64`, `net2` alone on
    /// the other two (`NIFE_NET_E1000E_ONLY`).
    E1000e,
}

impl BootNic {
    fn name(self) -> &'static str {
        match self {
            Self::VirtualIoNet => "virtio-net",
            Self::E1000e => "e1000e",
        }
    }
}

/// The line typed before the lease: the job that must wait for it, in the background so the
/// prompt is parked when the lease comes.
const EARLY_JOB: &str = "network_echo_client --mem 4 &";

/// What the early job says once its call completes.
const EARLY_JOB_ANSWER: &str = "echo peer 10.0.2.9:7777 answered: nife-net!";

/// What the lease boot types once the lease is in: a job that asks the boot's resolver a name.
const LATER_RESOLVING_JOB: &str = RESOLVING_LINE;

/// What [`LATER_RESOLVING_JOB`] says once the resolver has answered for the listed location.
const RESOLVED: &str = "passed over https://packages.basalt.test:8443";

/// The kernel's line when it built the stack on the `e1000e` itself.
const KERNEL_BUILT_LINE: &str = "link up; the kernel started net_stack on it";

/// The lease's second line, on a boot that starts a resolver.
const RESOLVER_LINE: &str = "name resolver up; asks 10.0.2.3, the lease's name server";

/// **How long the frames stay held with the early job waiting**, before they are released: long
/// enough for a job that did not wait to have answered.
const HELD_SECONDS: u64 = 5;

/// **Every lease boot `arch` has**: virtio-net and the `e1000e` on riscv64, the `e1000e` on
/// aarch64 and `x86_64`, whose virtio-net is a PCI function the boot stack does not start on
/// (milestone 1203 (the aarch64 and riscv64 runners move virtio to PCI behind their IOMMU)). True when every one passed.
pub(super) fn lease_boots(arch: &str) -> bool {
    let nics: &[BootNic] = if arch == "x86_64" || arch == "aarch64" {
        &[BootNic::E1000e]
    } else {
        &[BootNic::VirtualIoNet, BootNic::E1000e]
    };
    nics.iter().all(|&nic| lease_boot(arch, nic))
}

/// **One lease boot**: the leg's image, with `nic`'s frames held until the early job is typed.
fn lease_boot(arch: &str, nic: BootNic) -> bool {
    let x86 = arch == "x86_64";
    let kvm = x86 && kvm_is_usable();
    let nic_name = nic.name();
    eprintln!();
    eprintln!(
        "--- swish-check ({arch}): the lease over {nic_name} comes after the prompt, and a job \
         typed before it waits ---"
    );
    let sock = gpu_mon_socket(&format!("{arch}-lease-{nic_name}"));
    let _ = std::fs::remove_file(&sock);
    let mut cmd = swish_check_runner(arch, kvm, false, 4, None, "");
    cmd.env("NIFE_SCREEN_MON", &sock);
    cmd.env(
        "NIFE_NET_HOLD",
        match nic {
            BootNic::E1000e if !x86 => "net2",
            _ => "net0",
        },
    );
    if matches!(nic, BootNic::E1000e) && !x86 {
        cmd.env("NIFE_NET_E1000E_ONLY", "1");
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("swish-check ({arch}): failed to start the runner: {e}");
            return false;
        }
    };
    let mut stdin = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    let (console, reader) = Console::read(stdout);
    let failed = drive_the_lease(&console, &mut stdin, &sock, (nic, x86));
    stop_runner(&mut child, x86);
    let _ = reader.join();
    let _ = std::fs::remove_file(&sock);
    match failed {
        None => {
            eprintln!(
                "swish-check ({arch}): over {nic_name}, the prompt came with no lease, a job typed \
                 then waited, and the lease came after the prompt: the job's call completed and a \
                 later job resolved a name"
            );
            true
        }
        Some(why) => {
            let raw = console.raw.lock().expect("transcript lock").clone();
            eprintln!("{}", transcript_tail(&raw, 3000));
            eprintln!("swish-check ({arch}): FAIL over {nic_name}: {why}");
            false
        }
    }
}

/// **The lease boot's steps once its runner is up.** `None` when every one held, otherwise the
/// first that did not, in words for the failure line.
fn drive_the_lease(
    console: &Console,
    stdin: &mut std::process::ChildStdin,
    sock: &str,
    (nic, x86): (BootNic, bool),
) -> Option<String> {
    let boot_seconds = if x86 {
        SWISH_CHECK_BOOT_SECONDS * 2
    } else {
        SWISH_CHECK_BOOT_SECONDS
    };
    let line_seconds = if x86 {
        SWISH_CHECK_X86_LINE_SECONDS
    } else {
        SWISH_CHECK_LINE_SECONDS
    };
    // Criterion 1: the prompt, with the frames held, so with no lease.
    if !console.wait_after(0, &crate::install::SHELL_BANNER, boot_seconds)
        || !console.wait_for_prompt(boot_seconds)
    {
        return Some("the boot never reached a prompt with its NIC's frames held".to_string());
    }
    // The two NICs take different routes to the spawn service (the progenitor's on virtio-net,
    // the kernel's on the e1000e), so the boot must have taken the one this leg names.
    let kernel_built = transcript_now(&console.seen).contains(KERNEL_BUILT_LINE);
    if kernel_built != matches!(nic, BootNic::E1000e) {
        return Some(format!(
            "the boot {} `{KERNEL_BUILT_LINE}`, so its stack was not on the {}",
            if kernel_built { "said" } else { "never said" },
            nic.name()
        ));
    }
    if after_hand_over(&transcript_now(&console.seen)).contains(LEASE_LINE) {
        return Some(format!(
            "`{LEASE_LINE}` came while the NIC's frames were held: the hold held nothing"
        ));
    }
    // Criterion 3's first half: a job typed now waits on the network rather than failing.
    let at = console.mark();
    if writeln!(stdin, "{EARLY_JOB}").is_err() || stdin.flush().is_err() {
        return Some(format!("could not type `{EARLY_JOB}`"));
    }
    if !console.wait_after(at, "running in the background", line_seconds) {
        return Some(format!("`{EARLY_JOB}` did not start in the background"));
    }
    std::thread::sleep(std::time::Duration::from_secs(HELD_SECONDS));
    if since(console, at).contains(EARLY_JOB_ANSWER) {
        return Some(format!(
            "`{EARLY_JOB}` answered with the NIC's frames held: its call did not wait"
        ));
    }
    if !release_held_frames(sock) {
        return Some("the monitor did not turn the frame hold off".to_string());
    }
    // Criterion 2: the lease, after the prompt, and the early job's call completing.
    if !console.wait_after(at, LEASE_LINE, boot_seconds) {
        return Some(format!(
            "no `{LEASE_LINE}` within {boot_seconds}s of the frames' release"
        ));
    }
    if !console.wait_after(at, RESOLVER_LINE, line_seconds) {
        return Some("the lease started no name resolver".to_string());
    }
    if !console.wait_after(at, EARLY_JOB_ANSWER, line_seconds) {
        return Some(format!(
            "`{EARLY_JOB}`, typed before the lease, never answered `{EARLY_JOB_ANSWER}`"
        ));
    }
    // The prompt the lease's lines landed above is drawn again beneath them. The early job's
    // answer then follows it on its row, as any background job's output does.
    let after_lease = since(console, at);
    let redrawn = after_lease
        .find(RESOLVER_LINE)
        .is_some_and(|i| after_lease[i..].contains("\n$ "));
    if !redrawn {
        return Some("the prompt was not drawn again beneath the lease's lines".to_string());
    }
    // `jig` tries an entry's listed location by name only once an index copy names it.
    let at = console.mark();
    if writeln!(stdin, "jig update").is_err() || stdin.flush().is_err() {
        return Some("could not type `jig update`".to_string());
    }
    if !console.wait_after(at, "index updated: ", line_seconds) {
        return Some("`jig update`, typed after the lease, wrote no index copy".to_string());
    }
    let at = console.mark();
    if writeln!(stdin, "{LATER_RESOLVING_JOB}").is_err() || stdin.flush().is_err() {
        return Some(format!("could not type `{LATER_RESOLVING_JOB}`"));
    }
    if !console.wait_after(at, RESOLVED, line_seconds) {
        return Some(format!(
            "`{LATER_RESOLVING_JOB}`, typed after the lease, did not say `{RESOLVED}`"
        ));
    }
    let answer = since(console, at);
    if let Some(refused) = answer.lines().find(|l| l.contains(": NetworkUnreachable")) {
        return Some(format!(
            "`{LATER_RESOLVING_JOB}` asked a name that never reached the name server: {:?}",
            refused.trim()
        ));
    }
    kernel_fault_failure(&after_hand_over(&transcript_now(&console.seen)))
}

/// **Turn the boot NIC's frame hold off** over the monitor on `sock`, which releases every frame
/// it held. False when the monitor did not answer or refused.
fn release_held_frames(sock: &str) -> bool {
    crate::scanout::Monitor::connect(sock)
        .and_then(|mut monitor| monitor.turn_off("/objects/lease-hold"))
        .is_ok()
}

/// What the console has printed since `at`, a [`Console::mark`], with any gauge taken out.
fn since(console: &Console, at: usize) -> String {
    degauge(&console.seen.lock().expect("transcript lock")[at..])
}
