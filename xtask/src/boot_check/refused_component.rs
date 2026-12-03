//! **A component the measurement table does not vouch for costs its own service and no more**:
//! [`boot_check`](super::boot_check)'s refused legs. Each boots an archive in which one component
//! differs by a byte from the one measured, and requires the line that says so and the prompt.
//!
//! # BUGS
//!
//! - The line reaches the console through the progenitor's own output page, so these legs read the
//!   refusals it prints and not `input`, `swish` and `job_undertaker`, whose refusal halts the boot.
//! - The disks are blank: every refusal here comes before a driver starts, so nothing reads them.
//! - The controller leg is `x86_64` only. No loader on the other two says `boot-medium=nvme`.
//!
//! Name: provisional, minted 2026-12-03 (UTC) by lane/announce-needs-its-window.

use std::path::{Path, PathBuf};

use super::{boot_check_policy, start_boot_check_leg, watch_boot};
use crate::host::workspace_root;

/// One refusal: what to tamper with, the machine that reaches it, and the line it must print.
struct Refusal {
    component: &'static str,
    /// What the kernel needs attached, or told, to offer the component's service at all.
    machine: Machine,
    line: &'static str,
    /// The architectures (as `--arch` spells them) that offer it.
    architectures: &'static [&'static str],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Machine {
    NoDisk,
    /// Two virtio disks; the second is the filesystem's.
    VirtualIo,
    /// An NVMe controller, and a command line that says the boot came from it.
    NonVolatileMemoryExpress,
}

const EVERY: &[&str] = &["aarch64", "riscv64", "x86_64"];

const REFUSALS: [Refusal; 4] = [
    Refusal {
        component: "clock",
        machine: Machine::NoDisk,
        line: "progenitor: no clock service (clock not vouched)",
        architectures: EVERY,
    },
    Refusal {
        component: "root_supervisor",
        machine: Machine::NoDisk,
        line: "progenitor: no supervision tree (root_supervisor, spawner or sub_server_supervisor not vouched)",
        architectures: EVERY,
    },
    Refusal {
        component: "block_driver",
        machine: Machine::VirtualIo,
        line: "progenitor: no file service (block_driver or redoxfs_server not vouched)",
        architectures: EVERY,
    },
    Refusal {
        component: "non_volatile_memory_express",
        machine: Machine::NonVolatileMemoryExpress,
        line: "progenitor: no file service (non_volatile_memory_express, redoxfs_server or disk_tree not vouched)",
        architectures: &["x86_64"],
    },
];

/// Boot `arch` once per refusal it can reach, on the kernel and archive its ordinary leg booted.
pub(super) fn legs(arch: &str, runner: &str, kernel: &Path, archive: &Path) -> bool {
    let mut ok = true;
    for refusal in REFUSALS.iter().filter(|r| r.architectures.contains(&arch)) {
        if let Err(why) = leg(refusal, arch, runner, kernel, archive) {
            eprintln!(
                "boot-check ({arch}): FAILED with {} unvouched: {why}",
                refusal.component
            );
            ok = false;
        }
    }
    ok
}

fn leg(
    refusal: &Refusal,
    arch: &str,
    runner: &str,
    kernel: &Path,
    archive: &Path,
) -> Result<(), String> {
    let component = refusal.component;
    eprintln!();
    eprintln!("--- boot-check ({arch}): the archive's {component} is not the one measured ---");
    let tampered = tampered_archive(refusal, arch, archive)?;
    let mut child = start_boot_check_leg(
        arch,
        runner,
        kernel,
        &tampered,
        &disks(refusal.machine, arch)?,
    )
    .ok_or("the emulator did not start")?;
    let log_path = format!("target/boot-check-{arch}-refused-{component}.log");
    let session = watch_boot(arch, &mut child, &boot_check_policy(), &log_path)
        .ok_or("the console could not be read")?;
    eprintln!("boot-check ({arch}): {}", session.summary());

    if !matches!(session.outcome, serial_console::watch::Outcome::Reached(_))
        || session.progress.failure().is_some()
    {
        return Err(format!(
            "the boot did not carry on to a prompt; log at {log_path}"
        ));
    }
    let log = std::fs::read(&log_path).map_err(|e| format!("reading {log_path}: {e}"))?;
    let said = String::from_utf8_lossy(&log)
        .lines()
        .filter(|l| l.contains(refusal.line))
        .count();
    if said != 1 {
        return Err(format!(
            "{:?} was printed {said} times, not once; log at {log_path}",
            refusal.line
        ));
    }
    Ok(())
}

/// A copy of `archive` with one byte of the refused component changed, and beside it the loader's
/// digests, which cover the progenitor and the table and so still hold.
fn tampered_archive(refusal: &Refusal, arch: &str, archive: &Path) -> Result<PathBuf, String> {
    let read = |p: &Path| std::fs::read(p).map_err(|e| format!("reading {}: {e}", p.display()));
    let digests = |p: &Path| PathBuf::from(format!("{}.loader-digests", p.display()));
    let mut image = read(archive)?;
    let at = {
        let files = nifefs::Fs::parse(&image).map_err(|e| format!("the archive: {e:?}"))?;
        let bytes = files
            .read(refusal.component)
            .filter(|b| !b.is_empty())
            .ok_or("the archive has no such component")?;
        bytes.as_ptr() as usize - image.as_ptr() as usize + bytes.len() / 2
    };
    image[at] ^= 1;
    let copy = workspace_root().join(format!("target/boot-check-{arch}-refused.img"));
    let mut words = read(&digests(archive))?;
    if refusal.machine == Machine::NonVolatileMemoryExpress {
        words.push(b' ');
        words.extend_from_slice(boot_slot::medium::NVME.as_bytes());
    }
    for (path, bytes) in [(copy.clone(), image), (digests(&copy), words)] {
        std::fs::write(&path, bytes).map_err(|e| format!("writing {}: {e}", path.display()))?;
    }
    Ok(copy)
}

/// The blank disks `machine` needs, as the runner's environment.
fn disks(machine: Machine, arch: &str) -> Result<Vec<(&'static str, PathBuf)>, String> {
    let blank = |suffix: &str| {
        let path = workspace_root().join(format!("target/boot-check-{arch}-blank{suffix}.img"));
        std::fs::write(&path, vec![0u8; 1024 * 1024])
            .map_err(|e| format!("writing {}: {e}", path.display()))?;
        Ok::<_, String>(path)
    };
    Ok(match machine {
        Machine::NoDisk => Vec::new(),
        Machine::VirtualIo => {
            blank("-pci")?;
            blank("-redoxfs")?;
            vec![("NIFE_DISK", blank("")?)]
        }
        Machine::NonVolatileMemoryExpress => vec![("NIFE_NVME", blank("-nvme")?)],
    })
}
