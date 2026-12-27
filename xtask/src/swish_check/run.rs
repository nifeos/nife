//! **The `cargo xtask swish-check` verb**: its flags, the probes of milestone 342, and the
//! loop over the legs. `main.rs` reaches [`swish_check`] through the parent's re-export.
//!
//! Name: provisional (milestone 847's lane, 2026-10-11 UTC; §280 (the swish-check harness
//! splits into submodules, with its script in one)).

use super::*;
use crate::arguments::{Flag, Words};

/// **The probes of milestone 342 (the kernel and the `console` server drive one UART from two
/// address spaces)** (names provisional): what the kernel is built to do on top of the
/// ordinary leg. `--flood` prints a kernel line every ten ticks once the log service attaches, and
/// the leg fails if any of them landed anywhere but on a line of its own. `--flood-detached` is
/// the same flood with the kernel never trusting its drainer: every line direct, which is the
/// kernel before milestone 342, and the leg reports how many splices that made. `--panic-probe`
/// panics on the thirtieth flood line and checks the panic reached the UART.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Probe {
    None,
    Flood,
    FloodDetached,
    Panic,
    /// `--input-race`: the input driver holds after every drain (`components/input_race_probe`)
    /// and Enter follows each line by [`INPUT_RACE_ENTER_PAUSE_MILLISECONDS`], so Enter lands inside the
    /// hold on every line. That is the window where clearing the PL011's interrupt after the
    /// drain would strand a byte in its FIFO and stop all input. One boot, the first script.
    InputRace,
    /// `--file-service-restart`: the first filesystem server the supervision tree starts dies at
    /// its second write (`components/file_service_restart_probe`), and the boot must show the death,
    /// the rebuild, and a read that still works through the shell's original capability
    /// (milestone 811 (the boot services leave the kernel)). One boot, its own script.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
    FileServiceRestart,
    /// `--block-driver-restart`: the first `block_driver` the supervision tree starts on a direct
    /// disk dies in its first marked write (`components/block_driver_restart_probe`), and the boot
    /// must show the rebuild and a file service that answers after it. One boot, its own script.
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
    BlockDriverRestart,
    /// `--lingering-session`: a graphical session reports its end and keeps running
    /// (`components/lingering_session_probe`), and the next launch must be refused, because the
    /// reset before it would stop the first session's drivers.
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
    LingeringSession,
    /// `--graphical-session-reset`: `gpu_driver` refuses a direct device its builder did not reset
    /// (`components/graphical_session_reset_probe`), and a second session must still come up. One
    /// boot, with a gpu and no keyboard.
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
    GraphicalSessionReset,
    /// `--direct-carve-refused`: the kernel refuses every direct grant's carve at boot (its
    /// `direct_carve_refusal_probe` feature), so each PCI virtio device falls back to its mediated
    /// grant, and every boot of the leg must still pass with no device granted direct. A route the
    /// refused grant left behind would refuse the mediated driver its interrupts. Every boot.
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
    DirectCarveRefused,
    /// `--lost-reschedule`: the kernel loses every reschedule owed to one core (its
    /// `lost_reschedule_test` feature), and the boot must print the stall report and the thread
    /// dump within [`LOST_RESCHEDULE_REPORT_SECONDS`] of the first one lost (milestone 1192 (a
    /// lost reschedule in a release image reports itself)). One boot, nothing typed: the stranded
    /// thread may be one the prompt needs.
    ///
    /// Name: provisional (milestone 1192's lane, 2026-11-30 UTC).
    LostReschedule,
    /// `--window-image`: one boot with 1 GiB of memory that runs an image as wide as the shell's
    /// image window ([`SWISH_CHECK_WINDOW_IMAGE_BOOT`]), the line that makes the root's growth
    /// margin and the progenitor's build ceiling bite. Its own boot, so CI can run it in a job of
    /// its own: reading and laying 64 MiB under emulation takes minutes.
    ///
    /// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
    WindowImage,
    /// `--fault-relay`: inside `swish -c`, a held job, a held head stage, a builtin-fed head, a
    /// file-fed head and a stage declaring a second stream trap on purpose (`job_sleeper` with a
    /// wait too long to count for the first two; `echo feed me | faulting_reader` through the relay
    /// for the builtin-fed head; `faulting_reader < probe_input` through the relay for the file-fed
    /// head, with `probe_input` created by the setup line; then a single-stage `2>` line,
    /// `faulting_diagnostic` with its diagnostics redirected to `diag_probe`, so the child shell
    /// holds each and reports its fault on its own exit endpoint). The refusal line asks the shell
    /// for `2>` on a line naming `feed_relay`, which it refuses with `declares no second output`
    /// and creates nothing. The declaring line is single-stage because only the pipeline tail may
    /// carry `2>`, `wc` declares no second stream, and `faulting_diagnostic` forbids input, so no
    /// two-stage line carrying its `2>` is legal; a single-stage line with `2>` is not plain and
    /// still goes through `run_pipeline` and `drain_diagnostics`. The boot must show one kernel kill
    /// for each faulting line, the fault sentence printed by the child, the lines' failure,
    /// `diag_probe` read back by the check line, and a prompt that answers the next line (milestone
    /// 52 (subshells without `fork`), nifeos/nife#4772, nifeos/nife#5383, nifeos/nife#5385). One
    /// boot, its own script. No kernel or program feature: the trap is the fixture's own.
    ///
    /// Name: provisional, minted 2026-12-13 (UTC) by lane/swish-check-fault-relay.
    FaultRelay,
}

/// How long after the first lost reschedule the stall report must print, in seconds: the kernel's
/// `sched::stall_report::LIMIT_MILLISECONDS` plus the ticks a loaded TCG host can fall behind.
/// Kept in step with that constant by hand; the probe prints the time it measured.
pub(super) const LOST_RESCHEDULE_REPORT_SECONDS: u64 = 10 + 20;

/// The pause before Enter under `--input-race`, in ms: well inside the driver's 200 ms hold.
pub(super) const INPUT_RACE_ENTER_PAUSE_MILLISECONDS: u64 = 50;

/// Each probe's flag. At most one is given; two would boot one and report the other.
const PROBES: &[(&str, Probe)] = &[
    ("--flood", Probe::Flood),
    ("--flood-detached", Probe::FloodDetached),
    ("--panic-probe", Probe::Panic),
    ("--input-race", Probe::InputRace),
    ("--file-service-restart", Probe::FileServiceRestart),
    ("--block-driver-restart", Probe::BlockDriverRestart),
    ("--lingering-session", Probe::LingeringSession),
    ("--graphical-session-reset", Probe::GraphicalSessionReset),
    ("--direct-carve-refused", Probe::DirectCarveRefused),
    ("--lost-reschedule", Probe::LostReschedule),
    ("--window-image", Probe::WindowImage),
    ("--fault-relay", Probe::FaultRelay),
];

/// Every word `swish-check` reads; any other is refused. `--graphical` and `--graphical-serial`
/// are read only to refuse them by name.
const SWISH_CHECK_FLAGS: &[Flag] = &[
    Flag::Value("--arch"),
    Flag::Switch("--release"),
    Flag::Switch("--flood"),
    Flag::Switch("--flood-detached"),
    Flag::Switch("--panic-probe"),
    Flag::Switch("--input-race"),
    Flag::Switch("--file-service-restart"),
    Flag::Switch("--block-driver-restart"),
    Flag::Switch("--lingering-session"),
    Flag::Switch("--graphical-session-reset"),
    Flag::Switch("--direct-carve-refused"),
    Flag::Switch("--lost-reschedule"),
    Flag::Switch("--window-image"),
    Flag::Switch("--fault-relay"),
    Flag::Switch("--composed"),
    Flag::Switch("--graphical"),
    Flag::Switch("--graphical-serial"),
];

static PROBE: std::sync::OnceLock<Probe> = std::sync::OnceLock::new();

static COMPOSED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// **Whether the legs boot a composed image** (`--composed`; milestone 909 (basalt composes the
/// bootable image from its packages)): the kernel, archive and, on x86_64, boot file that `cargo
/// xtask base-image <arch> --test` wrote under [`crate::base_image::composed_directory`], rather than the
/// image this tree's own build packs. Nothing of the image is built here, and the disk's seed
/// comes from that composition too: the recipe packages its catalog vouches for, which
/// `base-image` copies to `recipes/` beside the image, and `jig` from its archive. The flag is a
/// provisional name (milestone 909's lane, 2026-12-02 UTC). A composed leg ends with a boot on a
/// copy of the image's own launch volume that installs one package, and Linux's tools read the
/// result.
pub(super) fn composed() -> bool {
    *COMPOSED.get().unwrap_or(&false)
}

pub(super) fn probe() -> Probe {
    *PROBE.get().unwrap_or(&Probe::None)
}

/// **The probe the words name**, or [`Probe::None`]: at most one, and none with `--composed`
/// ([`probe_on_composed`]). A pure function over the words, so the refusals are host-tested.
fn read_probe(words: &Words) -> Result<Probe, String> {
    let (flag, probe) = match PROBES
        .iter()
        .filter(|(flag, _)| words.has(flag))
        .collect::<Vec<_>>()[..]
    {
        [] => (None, Probe::None),
        [(flag, probe)] => (Some(*flag), *probe),
        _ => return Err("swish-check: name one probe at a time".to_string()),
    };
    probe_on_composed(words.has("--composed"), flag)?;
    Ok(probe)
}

/// **A probe is refused on a composed image, by name** (milestone 909 (basalt composes the
/// bootable image from its packages)). A probe is a kernel or program feature built into the image
/// the leg boots, and `base-image` composes its image from packages, which carry none, so the two
/// together would boot an image without the probe and pass. `flag` is the probe's flag, or `None`.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane/909-region-check-on-composed-image.
fn probe_on_composed(composed: bool, flag: Option<&str>) -> Result<(), String> {
    match (composed, flag) {
        (true, Some(flag)) => Err(format!(
            "swish-check: {flag} cannot run with --composed: the probe is a feature built into \
             the kernel or a program, and the composed image came from packages that carry no \
             probe; run `script/swish-check {flag}` on this tree's image instead"
        )),
        _ => Ok(()),
    }
}

/// The kernel features a probe adds, comma-separated, or empty.
pub(super) fn probe_features() -> &'static str {
    match probe() {
        Probe::None => "",
        Probe::Flood => "console_flood",
        Probe::FloodDetached => "console_flood,kernel_log_detached",
        Probe::Panic => "kernel_log_panic_probe",
        Probe::LostReschedule => "lost_reschedule_test",
        Probe::DirectCarveRefused => "direct_carve_refusal_probe",
        Probe::InputRace
        | Probe::FileServiceRestart
        | Probe::BlockDriverRestart
        | Probe::LingeringSession
        | Probe::GraphicalSessionReset
        | Probe::WindowImage
        | Probe::FaultRelay => "",
    }
}

/// The `components` feature a probe adds, or `None`. Read by `archive::build_programs`.
pub(crate) fn probe_program_feature() -> Option<&'static str> {
    match probe() {
        Probe::InputRace => Some("components/input_race_probe"),
        Probe::FileServiceRestart => Some("components/file_service_restart_probe"),
        Probe::BlockDriverRestart => Some("components/block_driver_restart_probe"),
        Probe::LingeringSession => Some("components/lingering_session_probe"),
        Probe::GraphicalSessionReset => Some("components/graphical_session_reset_probe"),
        _ => None,
    }
}

/// What a flood line looks like: `kernel::kernel_log::flood_tick`'s sentence, indent included.
pub(super) const FLOOD_NEEDLE: &str = "  kernel flood:";
/// The whole line [`FLOOD_NEEDLE`] begins, as `kernel_log` prints it.
/// Name: provisional, minted 2026-12-03 (UTC) by lane/whole-gauge-lines-only.
pub(super) const FLOOD_TEMPLATES: &[&[GaugeSeg]] =
    &[&[GaugeSeg::Lit("  kernel flood: "), GaugeSeg::Num]];

/// Count the flood lines in a transcript: `(whole, spliced)`, a whole one being a line that is
/// exactly the sentence, and a spliced one any other place its text appears.
pub(super) fn flood_counts(raw: &str) -> (usize, usize) {
    let whole = raw
        .split('\n')
        .filter(|l| {
            l.strip_prefix(FLOOD_NEEDLE)
                .is_some_and(|n| n.trim_start().parse::<u64>().is_ok() && n.starts_with(' '))
        })
        .count();
    let all = raw.matches(FLOOD_NEEDLE.trim_start()).count();
    (whole, all - whole)
}

/// **Boot the system and type at it** (milestone 50 (pipes and redirection), notes/pipes.md).
/// Reads `--arch`, the probe flags and `--release`; returns whether every selected leg passed.
///
/// Nothing else that exercises the shell spawns through the real progenitor (the kernel plays it),
/// so a break in its spawn path, which presents as a boot that prints nothing, fails only here.
/// The script's lines answer each other rather than a constant: `echo hello world | wc` answers
/// `1 2 12`, the same bytes written `>` then `>>` to a file make `wc < gate` answer `2 4 24`, and
/// `date` with `caps date` shows a real clock and the capability behind it. That walks the
/// endowment: a real spawn, the FS service narrowed into the shell, and both redirections.
pub(crate) fn swish_check() -> bool {
    let words = match Words::of_this_run("swish-check", SWISH_CHECK_FLAGS) {
        Ok(words) => words,
        Err(why) => {
            eprintln!("{why}");
            return false;
        }
    };
    // Refused rather than read as nothing: a stale `--graphical` would otherwise run the plain legs
    // and print green for a boot it never made.
    if words.has("--graphical") || words.has("--graphical-serial") {
        eprintln!(
            "swish-check: --graphical and --graphical-serial no longer exist; the aarch64 and riscv64 \
             legs launch `graphical_terminal` themselves (see `swish_check_leg`)"
        );
        return false;
    }
    let probe = match read_probe(&words) {
        Ok(probe) => probe,
        Err(why) => {
            eprintln!("{why}");
            return false;
        }
    };
    let _ = PROBE.set(probe);
    let _ = COMPOSED.set(words.has("--composed"));
    // x86_64 boots under OVMF rather than PVH; see `swish_check_leg`.
    let legs = match words.arch() {
        Ok(None) => ArchLegs::ALL,
        Ok(Some(arch)) => arch.legs(),
        Err(why) => {
            eprintln!("swish-check: --arch {why}");
            return false;
        }
    };
    // `--release` boots what a customer's stick carries (`xtask stick` is release-only); the
    // stack gauge's numbers differ by profile, and debug is the deeper. Not in CI. Name provisional.
    if words.has("--release") {
        crate::RELEASE.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    // TCG only: the boot never exits and is killed, and HVF buys nothing for a gate that spends
    // its time in QEMU's serial.
    // SAFETY: `set_var`/`remove_var` became unsafe in edition 2024 because they race other
    // threads. xtask is single-threaded here: this runs on the main thread before the child
    // that reads it is spawned, and the only thread xtask ever starts (the transcript reader
    // in swish_check_boot) copies pipe bytes or polls a socket and never touches the
    // environment.
    unsafe { std::env::remove_var("NIFE_ACCEL") };
    if legs.aarch64() && !swish_check_leg("aarch64") {
        return false;
    }
    if legs.riscv64() && !swish_check_leg("riscv64") {
        return false;
    }
    if legs.x86_64() && !swish_check_leg("x86_64") {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(words: &[&str]) -> Result<Probe, String> {
        Words::read(
            "swish-check",
            words.iter().map(|w| w.to_string()),
            SWISH_CHECK_FLAGS,
        )
        .and_then(|words| read_probe(&words))
    }

    /// Every probe is refused on a composed image, read from the words as `swish-check` reads
    /// them, and the refusal names it; without `--composed` the probe is read, and `--composed`
    /// alone names none.
    #[test]
    fn every_probe_is_refused_on_a_composed_image_by_name() {
        for (flag, probe) in PROBES {
            let why = read(&["--composed", flag]).err().expect("refused");
            assert!(
                why.starts_with(&format!("swish-check: {flag} cannot run")),
                "{why}"
            );
            assert!(read(&[flag]) == Ok(*probe), "{flag} alone");
        }
        assert!(read(&["--composed"]) == Ok(Probe::None));
    }

    /// **Every switch that is not a probe is named here**, so a probe flag added to
    /// [`SWISH_CHECK_FLAGS`] without a row in [`PROBES`] fails this test rather than booting a
    /// composed image without the refusal.
    #[test]
    fn every_switch_but_these_is_a_probe() {
        const NOT_PROBES: [&str; 4] = [
            "--release",
            "--composed",
            "--graphical",
            "--graphical-serial",
        ];
        for flag in SWISH_CHECK_FLAGS {
            let Flag::Switch(name) = flag else { continue };
            assert!(
                NOT_PROBES.contains(name) || PROBES.iter().any(|(probe, _)| probe == name),
                "{name} is a switch, and neither a probe nor named as not one"
            );
        }
    }
}
