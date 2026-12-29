//! The userspace archives: the initial ramdisk each architecture's kernel is booted with.
//!
//! One packer per ISA, over the same program list, plus the check that every program the
//! tree loads by name is declared in a manifest the packer reads.

use crate::disk::{mkfs_elf, redoxfs_server_elf};
use crate::farm::{
    c_program_elf, cryptography_exerciser_elf, jig_elf, mdr_elf, package_fetch_exerciser_elf,
    pinned_tls_exerciser_elf, std_exerciser_elf, std_heap_contention_elf, std_rayon_elf,
    std_resolve_elf, std_threads_elf,
};
use crate::host::{bin_elf, workspace_root};
use crate::inspect::read_stripped;
use crate::measure::{boot_programs, write_measure_manifest};
use crate::{RISCV64_TARGET, TARGET, X86_TARGET, profile_dir};

/// **Build the two program packages, `components` and `fixtures`, for `target`**, in the run's
/// profile and with the attacker roles only when [`crate::CONFINEMENT_ATTACKERS`] says so. The one
/// place the three initial ramdisk builders ([`crate::user`], [`has_initial_ramdisk_riscv64`],
/// [`has_initial_ramdisk_x86`]) spell that build, so the feature cannot reach one architecture's
/// archive and not another's. Switching between a test and any other boot recompiles
/// `components`, because cargo fingerprints features; that is the price of the shipped image not
/// containing the attacker. Name provisional.
pub(crate) fn build_programs(target: &str) -> bool {
    let mut args = vec![
        "build",
        "-p",
        "components",
        "-p",
        "fixtures",
        "--target",
        target,
    ];
    if crate::CONFINEMENT_ATTACKERS.load(std::sync::atomic::Ordering::Relaxed) {
        args.extend(["--features", "components/confinement_attackers"]);
    }
    // A swish-check probe's own program feature (`--input-race`), on no other boot.
    if let Some(feature) = crate::swish_check::probe_program_feature() {
        args.extend(["--features", feature]);
    }
    if XHCI_PORT_PROBE.load(std::sync::atomic::Ordering::Relaxed) {
        args.extend(["--features", "components/xhci_port_probe"]);
    }
    if crate::coverage::PROGRAM_COVERAGE.load(std::sync::atomic::Ordering::Relaxed) {
        args.extend(["--features", "components/coverage,fixtures/coverage"]);
        let saved_rustflags = std::env::var_os("RUSTFLAGS");
        let saved_incremental = std::env::var_os("CARGO_INCREMENTAL");
        let saved_opt_level = std::env::var_os("CARGO_PROFILE_DEV_OPT_LEVEL");
        let rustflags = if target == X86_TARGET {
            "-C instrument-coverage -Zno-profiler-runtime -Zinline-llvm=no -C relocation-model=static --cfg aes_force_soft"
        } else {
            "-C instrument-coverage -Zno-profiler-runtime -Zinline-llvm=no"
        };
        // SAFETY: `set_var` and `remove_var` race other threads in edition 2024. xtask is
        // single-threaded here, before any child is spawned. `RUSTFLAGS` replaces the target's
        // configured flags, so the x86_64 arm restates them (`.cargo/config.toml`).
        // `CARGO_INCREMENTAL` is off because cargo splits a crate into objects the linker drops
        // when nothing refers to them, taking their coverage records out of the report.
        // `CARGO_PROFILE_DEV_OPT_LEVEL` is `s` because at level 0 an instrumented program outgrows
        // the page budgets its supervisors give it, and `-Zinline-llvm=no` keeps inlining from
        // moving a helper's buffers into `start`, which overflowed the one-page stack that
        // `kernel/src/user/raw_mode_service.rs` gives `line_editor`; a package that sets its own
        // `opt-level` in the root `Cargo.toml` keeps it.
        unsafe {
            std::env::set_var("RUSTFLAGS", rustflags);
            std::env::set_var("CARGO_INCREMENTAL", "0");
            std::env::set_var("CARGO_PROFILE_DEV_OPT_LEVEL", "s");
        }
        let built = crate::cargo_profiled(&args);
        // SAFETY: as above; the child has finished, and xtask is single-threaded.
        unsafe {
            match saved_rustflags {
                Some(value) => std::env::set_var("RUSTFLAGS", value),
                None => std::env::remove_var("RUSTFLAGS"),
            }
            match saved_incremental {
                Some(value) => std::env::set_var("CARGO_INCREMENTAL", value),
                None => std::env::remove_var("CARGO_INCREMENTAL"),
            }
            match saved_opt_level {
                Some(value) => std::env::set_var("CARGO_PROFILE_DEV_OPT_LEVEL", value),
                None => std::env::remove_var("CARGO_PROFILE_DEV_OPT_LEVEL"),
            }
        }
        return built;
    }
    crate::cargo_profiled(&args)
}

/// Whether this run's kernel carries `xhci_port_probe`, so the USB keyboard driver must send the
/// probe records it prints (`components/xhci_port_probe`). Set by `uefi::uefi_kernel`, read by
/// [`build_programs`]: the driver's records reach a kernel without the feature as a bogus
/// bring-up report, so the two never travel apart. Name: provisional, minted 2026-12-01 (UTC) by
/// lane/1060-xhci-bench-probe.
pub(crate) static XHCI_PORT_PROBE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Where the packed initial ramdisk archive is written.
pub(crate) fn initial_ramdisk_path() -> String {
    workspace_root()
        .join("target/initial-ramdisk.img")
        .display()
        .to_string()
}

/// Where the RISC-V initial ramdisk archive is written (milestone 20 (a portable HAL)). Separate
/// from the aarch64 one because it holds riscv64 ELFs, not aarch64 ones.
pub(crate) fn riscv64_initial_ramdisk_path() -> String {
    workspace_root()
        .join("target/initial-ramdisk-riscv64.img")
        .display()
        .to_string()
}

/// The packages a program can live in (milestone 175 (split `user/`)). See nifeos/record:notes/adding-a-program.md for
/// which one a new program belongs in.
const PROGRAM_PACKAGES: [&str; 2] = ["components", "fixtures"];

/// **Every program this tree builds**, read from the one place it is declared: the `[[bin]]` blocks
/// in `components/Cargo.toml` and `fixtures/Cargo.toml`, less the programs a package lists as
/// [`packaged_only`] (milestone 150 (adding a program should not need eight hand-maintained lists);
/// name provisional). All three archives pack exactly this list, in `Cargo.toml` order, which
/// nothing depends on: the progenitor looks entries up by name and [`initial_ramdisk_writer::measurement_table`] is sorted.
/// It is deliberately not filtered per architecture.
///
/// Refuses, rather than packing a partial archive, when a `[[bin]]` block has a shape
/// [`bin_names`] does not understand, and when [`check_declared_programs`] fails. See
/// nifeos/record:notes/adding-a-program/the-archives.md.
pub(crate) fn declared_programs() -> Result<&'static [String], String> {
    // Read once per `xtask` run: `test` packs three archives, and they must pack the same list.
    static DECLARED: std::sync::OnceLock<Result<Vec<String>, String>> = std::sync::OnceLock::new();
    let declared = DECLARED.get_or_init(|| {
        let mut names = Vec::new();
        let mut absent = Vec::new();
        for package in PROGRAM_PACKAGES {
            let path = workspace_root().join(package).join("Cargo.toml");
            let text = std::fs::read_to_string(&path)
                .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            names.extend(bin_names(&text).map_err(|e| format!("{}: {e}", path.display()))?);
            absent.extend(packaged_only(&text).map_err(|e| format!("{}: {e}", path.display()))?);
        }
        check_declared_programs(&names)?;
        for name in &absent {
            if !names.contains(name) {
                return Err(format!(
                    "`{name}` is packaged_only and no [[bin]] builds it"
                ));
            }
            if program_table::Program::ALL.iter().any(|p| p.name() == name)
                || boot_programs().contains(&name.as_str())
            {
                return Err(format!(
                    "`{name}` is packaged_only, and the shell or the boot needs it in the image"
                ));
            }
        }
        names.retain(|name| !absent.contains(name));
        Ok(names)
    });
    declared.as_deref().map_err(Clone::clone)
}

/// Read the stripped ELF of every [`declared_programs`] entry for one archive, `elf` mapping a
/// program name to where this architecture's build put it. `None` after saying why on stderr,
/// prefixed with `archive` so a failure names which of the three packers hit it.
fn declared_program_blobs(
    archive: &str,
    elf: impl Fn(&str) -> String,
) -> Option<Vec<(&'static str, Vec<u8>)>> {
    let names = match declared_programs() {
        Ok(names) => names,
        Err(e) => {
            eprintln!("{archive}: {e}");
            return None;
        }
    };
    let mut blobs = Vec::with_capacity(names.len());
    for name in names {
        match read_stripped(&elf(name)) {
            Ok(b) => blobs.push((name.as_str(), b)),
            Err(e) => {
                eprintln!("{archive}: cannot read {}: {e}", elf(name));
                return None;
            }
        }
    }
    Some(blobs)
}

/// **The programs a `Cargo.toml` says no boot image packs**: the `packaged_only` list under
/// `[package.metadata.nife]`, which cargo ignores and this reads (milestone 198 (a package
/// manager) rung 3a). They are built like every other program and reach a machine only as a
/// package. Empty when there is no such table. One line, `packaged_only = ["a", "b"]`, is the
/// whole shape it reads; any other line in that table is an error, because skipping it would pack
/// a program that was meant to arrive only as a package.
fn packaged_only(manifest: &str) -> Result<Vec<String>, String> {
    let mut inside = false;
    let mut names = Vec::new();
    for (i, raw) in manifest.lines().enumerate() {
        let line = raw.trim();
        if line.starts_with('[') {
            inside = line == "[package.metadata.nife]";
            continue;
        }
        if !inside || line.is_empty() || line.starts_with('#') {
            continue;
        }
        let list = line
            .strip_prefix("packaged_only")
            .map(str::trim_start)
            .and_then(|l| l.strip_prefix('='))
            .map(str::trim)
            .and_then(|l| l.strip_prefix('['))
            .and_then(|l| l.strip_suffix(']'))
            .ok_or_else(|| {
                format!(
                    "line {}: [package.metadata.nife] holds only `packaged_only = [\"name\", ...]`",
                    i + 1
                )
            })?;
        for item in list.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let name = item
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .ok_or_else(|| format!("line {}: `{item}` is not a quoted name", i + 1))?;
            names.push(name.to_string());
        }
    }
    Ok(names)
}

/// **The programs the `fixtures` package carries**: every `[[bin]]` block in
/// `fixtures/Cargo.toml` less its [`packaged_only`] list, which is the same pair of reads every
/// archive build makes.
///
/// Milestone 909 (basalt composes the bootable image from its packages) needs it because the image
/// a test boots carries these: the kernel's boot self-test runs two of them, and the shell's check
/// types at the others. The release image carries none of them, so they are not in
/// `packages/base-image.toml`; `cargo xtask base-image --test` adds this list to it.
pub(crate) fn fixture_programs() -> Result<Vec<String>, String> {
    let path = workspace_root().join("fixtures").join("Cargo.toml");
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut names = bin_names(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let absent = packaged_only(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    for name in &absent {
        if !names.contains(name) {
            return Err(format!(
                "`{name}` is packaged_only and no [[bin]] builds it"
            ));
        }
    }
    names.retain(|name| !absent.contains(name));
    Ok(names)
}

/// The `name` of every `[[bin]]` table in a `Cargo.toml`, in order.
///
/// **A reader for the subset of TOML this tree writes, and strict about it**, because DECISIONS
/// §46 keeps a TOML parser out of `xtask` for one list and a lenient scanner would be the worst of
/// both: it would silently skip the block it did not understand, and that program would be missing
/// from every archive. So a key it does not know inside a `[[bin]]` block is an error naming the key.
/// `required-features` in particular would mean cargo does not build the binary by default, which
/// is a thing the packer has to be taught rather than guess.
pub(crate) fn bin_names(manifest: &str) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    let mut in_bin = false;
    let mut current: Option<String> = None;
    let finish = |in_bin: bool, current: &mut Option<String>, names: &mut Vec<String>| {
        if !in_bin {
            return Ok(());
        }
        match current.take() {
            Some(n) => {
                names.push(n);
                Ok(())
            }
            None => Err("a [[bin]] block with no `name`".to_string()),
        }
    };
    for (i, raw) in manifest.lines().enumerate() {
        let line = raw.trim();
        if line.starts_with('[') {
            finish(in_bin, &mut current, &mut names)?;
            in_bin = line == "[[bin]]";
            continue;
        }
        if !in_bin || line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!(
                "line {}: not `key = value` inside a [[bin]] block",
                i + 1
            ));
        };
        match key.trim() {
            "name" => {
                let value = value.trim();
                let name = value
                    .strip_prefix('"')
                    .and_then(|v| v.strip_suffix('"'))
                    .filter(|v| !v.contains('"'))
                    .ok_or_else(|| format!("line {}: `name` is not a plain string", i + 1))?;
                current = Some(name.to_string());
            }
            "path" | "test" | "bench" => {}
            other => {
                return Err(format!(
                    "line {}: `{other}` in a [[bin]] block, which `xtask`'s bin_names does not \
                     know how to pack; teach it what the key means for the archives",
                    i + 1
                ));
            }
        }
    }
    finish(in_bin, &mut current, &mut names)?;
    Ok(names)
}

/// **Whether `name` is an archive entry built outside `components/` and `fixtures/`**: a program
/// `packages/base-image.toml` lists (`jig`, `mdr`, the file servers, `ext4_formatter` and `mkfs`),
/// one of [`TEST_PROGRAMS`] and [`BASALT_PROGRAMS`], or the compositor program from the pinned
/// `nifeos/display` checkout. Each archive builds or requires exactly these
/// ([`blobs_built_elsewhere`]). [`check_declared_programs`] and the lookup test both ask.
fn is_built_elsewhere(name: &str) -> bool {
    TEST_PROGRAMS.iter().any(|(n, _)| *n == name)
        || BASALT_PROGRAMS.iter().any(|(n, _)| *n == name)
        || name == "compositor"
        || crate::base_image::base_programs().is_ok_and(|base| base.iter().any(|b| b == name))
}

/// **A `std` program the shell can spawn, built by its own workspace rather than a `[[bin]]`**
/// (milestone 595 (provisional)). `program_table::Program::StdExerciser` is the first: it is
/// compiled with `-Zbuild-std` against the patched std farm, and an archive packs it only when the
/// run asks for the test programs, so the `[[bin]]` rule cannot apply to it. Both halves are
/// required, so a native `Program` with no binary still fails, and so does a `std` one nothing here
/// packs.
fn is_std_built_elsewhere(p: program_table::Program) -> bool {
    p.manifest().startup == moho_abi::grant::StartupContract::Std && is_built_elsewhere(p.name())
}

/// **What the declared list must agree with, checked every time an archive is packed.**
///
/// - It holds `progenitor`, so a scanner that stopped finding blocks fails here rather than
///   packing an archive that boots nothing (see
///   nifeos/record:design/roadmap/0401-a-gate-that-selects-the-set-it-judges.md).
/// - No name is declared twice, across both packages.
/// - Every program `grant_plan` lets the shell spawn is built; otherwise it passes every host test
///   and fails only at boot.
/// - Every program the kernel measures at boot ([`boot_programs`]) is built.
fn check_declared_programs(names: &[String]) -> Result<(), String> {
    let has = |n: &str| names.iter().any(|m| m == n);
    if !has("progenitor") {
        return Err(format!(
            "found {} programs and no `progenitor`: the [[bin]] reader is looking at the wrong \
             files or no longer understands them",
            names.len()
        ));
    }
    let mut sorted: Vec<&String> = names.iter().collect();
    sorted.sort();
    if let Some(w) = sorted.windows(2).find(|w| w[0] == w[1]) {
        return Err(format!("`{}` is declared by two [[bin]] blocks", w[0]));
    }
    for p in program_table::Program::ALL {
        if !has(p.name()) && !is_std_built_elsewhere(*p) {
            return Err(format!(
                "grant_plan declares `{}` spawnable from the shell, and no [[bin]] in {} builds it",
                p.name(),
                PROGRAM_PACKAGES.join(" or ")
            ));
        }
    }
    for b in boot_programs() {
        if !has(b) {
            return Err(format!("`{b}` is a boot program and no [[bin]] builds it"));
        }
    }
    Ok(())
}

/// **Build the RISC-V userspace archive** (milestone 20): build both program packages for riscv64
/// and pack each entry under its own name; the kernel enters `progenitor` and nothing else. Point
/// `NIFE_INITIAL_RAMDISK` at the result and boot the riscv kernel, e.g.:
///
/// ```text
/// cargo xtask initial-ramdisk-riscv64
/// NIFE_INITIAL_RAMDISK=target/initial-ramdisk-riscv64.img cargo run -p kernel \
///     --target riscv64imac-unknown-none-elf
/// ```
///
/// Name: ratified 2026-10-28 (UTC) (calef, relayed by the maintainer), renamed from
/// `initial_ramdisk_riscv64`: the question shape asks a `bool` `is_`, `has_`, `can_` or a finite
/// verb.
pub(crate) fn has_initial_ramdisk_riscv64() -> bool {
    // The whole package, never a `--bin` list: a list has to be kept in step with
    // `declared_programs` by hand. Every program compiles for this target.
    if !build_programs(RISCV64_TARGET) {
        return false;
    }

    let bin = |name: &str| {
        workspace_root()
            .join(format!(
                "target/{RISCV64_TARGET}/{}/{name}",
                crate::profile_dir()
            ))
            .display()
            .to_string()
    };
    // Every declared program, packed under its own name (milestone 150).
    let Some(mut blobs) = declared_program_blobs("initial-ramdisk-riscv64", bin) else {
        return false;
    };
    // Everything else it lists, built for riscv64 exactly as on aarch64. DECISIONS §19 is why
    // `rg`'s leg exists here at all: the same experiment on both ISAs, or a scope note says which
    // one it skipped and why.
    let Some(elsewhere) = blobs_built_elsewhere(
        "initial-ramdisk-riscv64",
        RISCV64_TARGET,
        "riscv64-unknown-nife",
    ) else {
        return false;
    };
    blobs.extend(elsewhere);
    // Measure the boot programs before the riscv kernel is built (milestone 22 phase B.1).
    let Some((size, _)) = write_archive(
        "initial-ramdisk-riscv64",
        "riscv64",
        &riscv64_initial_ramdisk_path(),
        "the archive",
        &blobs,
    ) else {
        return false;
    };
    eprintln!(
        "wrote {} ({size} bytes): progenitor, least_authority_demo",
        riscv64_initial_ramdisk_path()
    );
    true
}

/// Where the `x86_64` initial ramdisk archive is written (milestone 161 (the x86_64 kernel port)).
/// Separate from the other two because it holds `x86_64` ELFs, and the kernel's loader refuses
/// anything whose `e_machine` is not its own (`static_elf`'s `EXPECTED_MACHINE`).
pub(crate) fn x86_initial_ramdisk_path() -> String {
    workspace_root()
        .join("target/initial-ramdisk-x86_64.img")
        .display()
        .to_string()
}

/// **Build the `x86_64` userspace archive** (milestone 161): build both program packages for
/// `x86_64-unknown-none` and pack the same programs the other two archives pack
/// ([`declared_programs`]).
///
/// ```text
/// cargo xtask initial-ramdisk-x86
/// NIFE_INITIAL_RAMDISK=target/initial-ramdisk-x86_64.img cargo run -p kernel \
///     --target x86_64-unknown-none
/// ```
///
/// Name: ratified 2026-10-28 (UTC) (calef, relayed by the maintainer), renamed from
/// `initial_ramdisk_x86`: the question shape asks a `bool` `is_`, `has_`, `can_` or a finite verb.
pub(crate) fn has_initial_ramdisk_x86() -> bool {
    if !build_programs(X86_TARGET) {
        return false;
    }

    let bin = |name: &str| {
        workspace_root()
            .join(format!("target/{X86_TARGET}/{}/{name}", profile_dir()))
            .display()
            .to_string()
    };
    let Some(mut blobs) = declared_program_blobs("initial-ramdisk-x86", bin) else {
        return false;
    };
    // Everything else it lists, built for this target. The FS server and `mkfs` build here
    // (milestone 164 (x86_64 userspace can't build `aes`)) only because `.cargo/config.toml` sets
    // `--cfg aes_force_soft` for it.
    let Some(elsewhere) =
        blobs_built_elsewhere("initial-ramdisk-x86", X86_TARGET, "x86_64-unknown-nife")
    else {
        return false;
    };
    blobs.extend(elsewhere);
    // Measure the boot programs before the x86 kernel is built (milestone 22 (trusted init) phase
    // B.1). With no manifest the generated `TRUST_ROOT` is empty and `trust::require` refuses every
    // boot program as `Unmeasured`. `write_archive` also packs the image's package source (§19
    // (architectural parity is a tenet)).
    let Some((size, entries)) = write_archive(
        "initial-ramdisk-x86",
        "x86_64",
        &x86_initial_ramdisk_path(),
        "the archive",
        &blobs,
    ) else {
        return false;
    };
    eprintln!(
        "wrote {} ({size} bytes): progenitor plus {entries} entries",
        x86_initial_ramdisk_path(),
    );
    true
}

/// **Build the aarch64 userspace archive**: pack the built user ELFs into the nifefs initial
/// ramdisk the kernel hands the progenitor (milestone 19f (run a real workload)). The kernel reads
/// the `progenitor` entry to boot, and the progenitor loads the rest by name. Unlike its siblings
/// this only packs: `user()` builds and then calls it, and so does every command that boots the
/// aarch64 kernel, including the `initial-ramdisk-aarch64` subcommand. The image is generated and
/// never checked in. See nifeos/record:notes/adding-a-program/the-archives.md.
///
/// Name: ratified 2026-10-28 (UTC) (calef, relayed by the maintainer), renamed from
/// `initial_ramdisk_aarch64`: the question shape asks a `bool` `is_`, `has_`, `can_` or a finite
/// verb.
pub(crate) fn has_initial_ramdisk_aarch64() -> bool {
    let Some(mut blobs) =
        declared_program_blobs("initial-ramdisk-aarch64", |name| bin_elf(name, TARGET))
    else {
        return false;
    };
    let Some(elsewhere) =
        blobs_built_elsewhere("initial-ramdisk-aarch64", TARGET, "aarch64-unknown-nife")
    else {
        return false;
    };
    blobs.extend(elsewhere);
    // Measure the boot program before the kernel is built (milestone 22 phase B.1). Every caller
    // reaches the kernel build through `user()`, which calls this, so the manifest is always current
    // by the time `kernel/build.rs` reads it.
    write_archive(
        "initial-ramdisk-aarch64",
        "aarch64",
        &initial_ramdisk_path(),
        "the initial ramdisk archive",
        &blobs,
    )
    .is_some()
}

/// **Whether this run's archives carry the test programs**: the `std` exercisers, the TLS graph's
/// workloads, the C library's contract program ([`TEST_PROGRAMS`]) and the compositor program from
/// the pinned `nifeos/display` checkout. Set by what boots them,
/// the kernel suite (`suite::build_suite_programs`), `swish-check` when its leg types at
/// `std_exerciser`, and `bench --smp`; read by every packer, which then builds each for its own
/// target and refuses an archive without one. A release image and an interactive boot carry none.
///
/// Name: provisional, minted 2026-12-03 (UTC) by maintainer/archive-declared-list.
pub(crate) static PACKS_TEST_PROGRAMS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// **Whether this run's archives carry basalt's programs** ([`BASALT_PROGRAMS`]): set when the run
/// asks the kernel suite to require any of them (`NIFE_RIPGREP_REQUIRED`, `NIFE_IOPING_REQUIRED`,
/// `NIFE_HACKBENCH_REQUIRED` or `NIFE_SPEEDTEST1_REQUIRED`, which `system_tests/build.rs` also
/// reads), as `script/ci-build`'s `rg-threads` rows do. They are never in the base image (calef,
/// 2026-10-07 UTC, for `rg`), and they come from basalt's pinned packages over the network
/// (`cargo xtask basalt-fetch`), so no other image build needs either. The packer fetches nothing:
/// it refuses an archive without one and names the command.
///
/// Name: provisional, minted 2026-12-03 (UTC) by maintainer/archive-declared-list.
pub(crate) fn is_basalt_packed() -> bool {
    [
        "NIFE_RIPGREP_REQUIRED",
        "NIFE_IOPING_REQUIRED",
        "NIFE_HACKBENCH_REQUIRED",
        "NIFE_SPEEDTEST1_REQUIRED",
    ]
    .iter()
    .any(|v| std::env::var_os(v).is_some_and(|v| !v.is_empty()))
}

/// A program's archive name, and where its build for a `std` triple puts it.
type FarmProgram = (&'static str, fn(&str) -> std::path::PathBuf);

/// **The test programs** [`PACKS_TEST_PROGRAMS`] adds, in the order every archive packs them: the
/// `std_exerciser` workspace's five (milestones 27, 801 and 812), the TLS graph's three (milestones
/// 442, 501 and 801) and the C library's contract program (milestone 869 (the C library's headers
/// cannot drift, and its contract is tested in nife)).
const TEST_PROGRAMS: [FarmProgram; 9] = [
    ("std_exerciser", std_exerciser_elf),
    ("std_resolve", std_resolve_elf),
    ("std_threads", std_threads_elf),
    ("std_heap_contention", std_heap_contention_elf),
    ("std_rayon", std_rayon_elf),
    ("cryptography_exerciser", cryptography_exerciser_elf),
    ("pinned_tls_exerciser", pinned_tls_exerciser_elf),
    ("package_fetch_exerciser", package_fetch_exerciser_elf),
    ("c_library_contract", c_library_contract_elf),
];

/// **basalt's programs** [`is_basalt_packed`] adds: the program members of its ripgrep, ioping,
/// hackbench and SQLite packages (milestones 810, 906, 907 and 897). The archive name `rg` is what
/// the program is called everywhere else in the world.
const BASALT_PROGRAMS: [FarmProgram; 4] = [
    ("rg", crate::basalt::ripgrep_elf),
    ("ioping", crate::basalt::ioping_elf),
    ("hackbench", crate::basalt::hackbench_elf),
    ("speedtest1", crate::basalt::speedtest1_elf),
];

/// Where [`crate::farm::build_c_library_contract`] puts the contract program for `triple`.
fn c_library_contract_elf(triple: &str) -> std::path::PathBuf {
    c_program_elf("c_library_contract", triple)
}

/// **The names an archive is declared to carry**: [`declared_programs`], then every program
/// `packages/base-image.toml` lists, then the opt-ins this run set ([`TEST_PROGRAMS`],
/// [`BASALT_PROGRAMS`]). Read apart from the blobs, so
/// [`initial_ramdisk_writer::compose`] refuses a packer that dropped one on the way.
fn listed_programs() -> Result<Vec<String>, String> {
    let mut listed: Vec<String> = declared_programs()?.to_vec();
    let mut add = |name: &str| {
        if !listed.iter().any(|l| l == name) {
            listed.push(name.to_string());
        }
    };
    for name in crate::base_image::base_programs()? {
        add(&name);
    }
    if PACKS_TEST_PROGRAMS.load(std::sync::atomic::Ordering::Relaxed) {
        TEST_PROGRAMS.iter().for_each(|(name, _)| add(name));
        add("compositor");
    }
    if is_basalt_packed() {
        BASALT_PROGRAMS.iter().for_each(|(name, _)| add(name));
    }
    Ok(listed)
}

/// **Every entry an archive for the bare `target` carries from outside `components/` and
/// `fixtures/`, each built here from this tree for that target** (`triple` is its `std` triple).
/// `None` after saying why, prefixed with `label`, when one did not build or cannot be read: an
/// archive is never packed without an entry it lists ([`listed_programs`]).
///
/// - The programs `packages/base-image.toml` lists that no `[[bin]]` builds: `jig` and `mdr` from
///   the patched farm, the ext4 server program and `ext4_formatter`, the RedoxFS server and `mkfs`
///   from their own workspaces. A listed program this does not know how to build is refused by
///   name.
/// - [`TEST_PROGRAMS`] and the compositor program from the pinned `nifeos/display` checkout, when
///   [`PACKS_TEST_PROGRAMS`] is set.
/// - [`BASALT_PROGRAMS`], when [`is_basalt_packed`]; fetched, never built here.
fn blobs_built_elsewhere(
    label: &str,
    target: &str,
    triple: &str,
) -> Option<Vec<(&'static str, Vec<u8>)>> {
    let base = match crate::base_image::base_programs() {
        Ok(base) => base,
        Err(e) => {
            eprintln!("{label}: {e}");
            return None;
        }
    };
    let declared = declared_programs().ok()?;
    let mut blobs = Vec::new();
    let mut file_servers_built = false;
    for name in base.iter().filter(|n| !declared.contains(n)) {
        let (name, built, elf) = match name.as_str() {
            "jig" => ("jig", crate::farm::build_jig(triple), jig_elf(triple)),
            "mdr" => ("mdr", crate::farm::build_mdr(triple), mdr_elf(triple)),
            "redoxfs_server" | "mkfs" | "ext4_server_program" | "ext4_formatter" => {
                // One build makes all four.
                let built = file_servers_built || crate::disk::file_servers_build(target);
                file_servers_built = built;
                let result = if built {
                    Ok(())
                } else {
                    Err(format!("building the file servers for {target} failed"))
                };
                match name.as_str() {
                    "mkfs" => ("mkfs", result, mkfs_elf(target).into()),
                    "ext4_server_program" => {
                        let (result, elf) =
                            match crate::disk::ext4_program_elf(target, "ext4_server_program") {
                                Ok(path) => (result, std::path::PathBuf::from(path)),
                                Err(error) => (
                                    if result.is_ok() { Err(error) } else { result },
                                    std::path::PathBuf::new(),
                                ),
                            };
                        ("ext4_server_program", result, elf)
                    }
                    "ext4_formatter" => {
                        let (result, elf) =
                            match crate::disk::ext4_program_elf(target, "ext4_formatter") {
                                Ok(path) => (result, std::path::PathBuf::from(path)),
                                Err(error) => (
                                    if result.is_ok() { Err(error) } else { result },
                                    std::path::PathBuf::new(),
                                ),
                            };
                        ("ext4_formatter", result, elf)
                    }
                    _ => ("redoxfs_server", result, redoxfs_server_elf(target).into()),
                }
            }
            other => {
                eprintln!(
                    "{label}: packages/base-image.toml lists `{other}`, no [[bin]] in {} builds \
                     it, and this packer does not know what does",
                    PROGRAM_PACKAGES.join(" or ")
                );
                return None;
            }
        };
        if let Err(e) = built {
            eprintln!("{label}: {e}");
            return None;
        }
        blobs.push((name, required_blob(label, name, &elf, "its build above")?));
    }
    if PACKS_TEST_PROGRAMS.load(std::sync::atomic::Ordering::Relaxed) {
        if let Err(e) = crate::farm::build_std_exerciser(triple) {
            eprintln!("{label}: {e}");
            return None;
        }
        if !crate::farm::tls_graph(&[triple]) || !crate::farm::build_c_library_contract(&[triple]) {
            eprintln!("{label}: a test program did not build for {triple} (the error is above)");
            return None;
        }
        for (name, elf) in TEST_PROGRAMS {
            blobs.push((
                name,
                required_blob(label, name, &elf(triple), "its build above")?,
            ));
        }
        push_compositor_program(label, target, &mut blobs)?;
    }
    if is_basalt_packed() {
        for (name, elf) in BASALT_PROGRAMS {
            let bytes = required_blob(label, name, &elf(triple), "`cargo xtask basalt-fetch`")?;
            blobs.push((name, bytes));
        }
    }
    Some(blobs)
}

/// **Build the compositor program for `target` and push it into `blobs`.** A test-only program from
/// the pinned `nifeos/display` checkout: no release image carries the compositor. `None` after
/// saying why, prefixed with `label`, when it did not build or cannot be read.
fn push_compositor_program(
    label: &str,
    target: &str,
    blobs: &mut Vec<(&'static str, Vec<u8>)>,
) -> Option<()> {
    if !crate::disk::compositor_program_build(target) {
        eprintln!("{label}: the compositor program did not build for {target}");
        return None;
    }
    let elf = match crate::disk::compositor_program_elf(target) {
        Ok(path) => std::path::PathBuf::from(path),
        Err(error) => {
            eprintln!("{label}: {error}");
            return None;
        }
    };
    blobs.push((
        "compositor",
        required_blob(label, "compositor", &elf, "its build above")?,
    ));
    Some(())
}

/// The stripped bytes at `elf`, or `None` after saying on stderr that `name` is listed and cannot
/// be read, and that `source` makes it.
fn required_blob(label: &str, name: &str, elf: &std::path::Path, source: &str) -> Option<Vec<u8>> {
    match read_stripped(&elf.display().to_string()) {
        Ok(bytes) => Some(bytes),
        Err(e) => {
            eprintln!(
                "{label}: `{name}` is listed for this archive and cannot be read at {}: {e}; \
                 {source} makes it",
                elf.display()
            );
            None
        }
    }
}

/// **Pack `blobs` and the entries every archive carries into one nifefs image**, write it to
/// `path`, and write the measurement manifest the kernel build reads. `Some((bytes, entries))` on
/// success; `None` after saying why, prefixed with `label`. `what` names the archive in the one
/// message that has always spelled it per architecture.
///
/// The image's package source is built from this tree's recipes
/// ([`crate::package::image_catalog`]); [`write_archive_with`] is the same packer for an image
/// composed elsewhere, whose catalog and index sources come from its packages.
fn write_archive(
    label: &str,
    arch: &str,
    path: &str,
    what: &str,
    blobs: &[(&str, Vec<u8>)],
) -> Option<(usize, usize)> {
    // **The image's package source** (milestone 198 (a package manager) rung 3a): every recipe
    // under `packages/` for this architecture is built, written where the package tests' HTTP peer
    // serves it, and its catalog line packed here, *above* the measurement table so the kernel's
    // trust root vouches for it. `package_archive::CATALOG`'s doc has why.
    let catalog = match crate::package::image_catalog(arch) {
        Ok(catalog) => catalog,
        Err(complaint) => {
            eprintln!("{label}: the image's package source: {complaint}");
            return None;
        }
    };
    // And where the image says its index is (milestone 801), measured the same way.
    let sources = match crate::package::image_index_sources() {
        Ok(sources) => sources,
        Err(complaint) => {
            eprintln!("{label}: the image's index sources: {complaint}");
            return None;
        }
    };
    let listed = match listed_programs() {
        Ok(listed) => listed,
        Err(complaint) => {
            eprintln!("{label}: {complaint}");
            return None;
        }
    };
    let contents = ArchiveContents {
        blobs,
        listed: &listed,
        catalog: &catalog,
        sources: &sources,
    };
    write_archive_with(label, arch, path, what, &contents)
}

/// **Pack an image whose catalog and index sources are given** (milestone 909 (basalt composes
/// the bootable image from its packages)): the one packer both builders reach, so an image composed
/// from packages carries the same catalog entry, index sources, measurement table and boot-program
/// checks as one built in this tree. An image missing a program its `listed` names is refused. The
/// packing is [`initial_ramdisk_writer::compose`]; this prints its refusals, writes the file and
/// the measurement manifest.
pub(crate) fn write_archive_with<N: AsRef<str>, L: AsRef<str>>(
    label: &str,
    arch: &str,
    path: &str,
    what: &str,
    contents: &ArchiveContents<'_, N, L>,
) -> Option<(usize, usize)> {
    let image = match initial_ramdisk_writer::compose(
        arch,
        contents.blobs,
        contents.listed,
        contents.catalog,
        contents.sources,
    ) {
        Ok(image) => image,
        Err(refusal) => {
            eprintln!("{}", refusal_text(&refusal, label, what));
            return None;
        }
    };
    if let Err(e) = std::fs::write(path, &image.bytes) {
        eprintln!("{label}: could not write {path}: {e}");
        return None;
    }
    (write_measure_manifest(arch, &image.bytes)
        && crate::measure::write_loader_digests(path, &image.bytes))
    .then_some((image.bytes.len(), image.entries))
}

/// **What one image is packed from**: the programs' bytes, the names it is declared to carry, its
/// package catalog and its index sources, as [`initial_ramdisk_writer::compose`] takes them.
///
/// Name: provisional, minted 2026-12-03 (UTC) by maintainer/archive-declared-list.
pub(crate) struct ArchiveContents<'a, N, L> {
    /// Each program's archive name and stripped ELF.
    pub(crate) blobs: &'a [(N, Vec<u8>)],
    /// Every program the image is declared to carry.
    pub(crate) listed: &'a [L],
    /// The image's package catalog.
    pub(crate) catalog: &'a str,
    /// Where the image says its index is.
    pub(crate) sources: &'a str,
}

/// What the packer's refusal says on stderr, each line prefixed with `label`. A missing `std`
/// program gets the command that builds it; every program outside the image band gets a line of its
/// own.
fn refusal_text(refusal: &initial_ramdisk_writer::Error, label: &str, what: &str) -> String {
    use initial_ramdisk_writer::Error;
    match refusal {
        Error::MissingListedPrograms { .. } => format!("{label}: {refusal}"),
        Error::MissingShippedProgram { .. } => format!(
            "{label}: {refusal}; building it failed (the error is above), and `cargo xtask std-exerciser` \
             builds it on its own"
        ),
        Error::OutsideImageBand(misfits) => misfits
            .iter()
            .map(|misfit| format!("{label}: {misfit}"))
            .collect::<Vec<_>>()
            .join("\n"),
        Error::ArchiveLargerThanItsWindow { .. } => format!("{label}: {refusal}"),
        Error::Pack { .. } => format!("{label}: could not build {what}: {refusal}"),
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    /// The `[[bin]]` reader against the shape both packages write, and the two it must refuse
    /// rather than skip (milestone 150): a key it does not know, and a block with no name.
    #[test]
    fn bin_names_reads_the_blocks_and_refuses_what_it_does_not_understand() {
        let manifest = "[package]\nname = \"components\"\n\n# a comment\n[[bin]]\n\
                        name = \"wc\"\npath = \"src/wc.rs\"\ntest = false\nbench = false\n\n\
                        [[bin]]\nname = \"date\"\npath = \"src/date.rs\"\n\n\
                        [dependencies]\nname = \"not a bin\"\n";
        assert_eq!(bin_names(manifest).unwrap(), ["wc", "date"]);

        let gated = "[[bin]]\nname = \"x\"\nrequired-features = [\"y\"]\n";
        let e = bin_names(gated).unwrap_err();
        assert!(e.contains("required-features"), "{e}");

        let nameless = "[[bin]]\npath = \"src/x.rs\"\n[[bin]]\nname = \"y\"\n";
        assert!(bin_names(nameless).unwrap_err().contains("no `name`"));
    }

    /// The packer's refusals reach stderr as they always have: a missing `std` program with the
    /// command that builds it, and every misfit program on a line of its own.
    #[test]
    fn the_packers_refusals_keep_their_wording() {
        let blobs = [("progenitor", Vec::new())];
        let refusal =
            initial_ramdisk_writer::compose("x86_64", &blobs, &[] as &[&str], "", "").unwrap_err();
        let text = refusal_text(&refusal, "base-image", "the image");
        assert!(
            text.starts_with("base-image: the x86_64 archive has no `jig`"),
            "{text}"
        );
        assert!(
            text.ends_with("`cargo xtask std-exerciser` builds it on its own"),
            "{text}"
        );
    }

    /// **`packaged_only` reads its one shape and refuses anything else in its table** (milestone
    /// 198 rung 3a), and a manifest without the table packs everything.
    #[test]
    fn packaged_only_reads_its_list_and_refuses_what_it_does_not_understand() {
        let manifest = "[[bin]]\nname = \"greeting\"\n\n[package.metadata.nife]\n# why\n\
                        packaged_only = [\"greeting\", \"other\"]\n\n[dependencies]\n\
                        packaged_only = \"not this table\"\n";
        assert_eq!(packaged_only(manifest).unwrap(), ["greeting", "other"]);
        assert!(packaged_only("[[bin]]\nname = \"x\"\n").unwrap().is_empty());
        let stray = "[package.metadata.nife]\nsomething = 1\n";
        assert!(
            packaged_only(stray)
                .unwrap_err()
                .contains("only `packaged_only")
        );
        let bare = "[package.metadata.nife]\npackaged_only = [greeting]\n";
        assert!(
            packaged_only(bare)
                .unwrap_err()
                .contains("not a quoted name")
        );
    }

    /// **The tree's own declaration reads, and agrees with everything that checks it** (milestone
    /// 150): the two `Cargo.toml`s parse, every program `grant_plan` lets the shell spawn has a
    /// binary, and so do the boot programs. This is what `initial_ramdisk_*` runs before packing,
    /// run here so `script/lint`'s host pass catches a disagreement without building an archive.
    #[test]
    fn the_declared_programs_agree_with_grant_plan_and_the_boot_list() {
        let names = declared_programs().unwrap_or_else(|e| panic!("{e}"));
        // A floor, not a pin: a reader that silently stopped at the first package would still
        // find `progenitor`, and would pack a third of the system.
        assert!(names.len() > 60, "only {} programs declared", names.len());
        for p in program_table::Program::ALL {
            assert!(
                names.iter().any(|n| n == p.name()) || is_std_built_elsewhere(*p),
                "{}",
                p.name()
            );
        }
    }

    /// **Every program something in the tree loads by name is one the tree builds** (milestone
    /// 150's gate on removal). Deleting a `[[bin]]` block takes the program out of all three
    /// archives at once; this stops that being silent while a test or the progenitor still asks
    /// for it, where it would `skip!()` forever or fail at boot.
    ///
    /// **A textual scan, rung two rather than rung one**: it reads `program("name")` and
    /// `.read("name")` literals out of `kernel/src`, `system_tests/src` and
    /// `crates/system_initializer/src`. A name built at runtime or spelled otherwise is invisible to
    /// it. The set it judges is counted, so a scan that stopped matching fails rather than passes.
    #[test]
    fn every_program_the_tree_loads_by_name_is_declared() {
        let declared = declared_programs().unwrap_or_else(|e| panic!("{e}"));
        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    out.push(path);
                }
            }
        }
        let mut files = Vec::new();
        walk(&workspace_root().join("kernel/src"), &mut files);
        // The system tests look most programs up by name, and they left `kernel/src` for their own
        // image (milestone 609 (the system tests leave the kernel crate)).
        walk(&workspace_root().join("system_tests/src"), &mut files);
        walk(
            &workspace_root().join("crates/system_initializer/src"),
            &mut files,
        );
        let mut named = std::collections::BTreeSet::new();
        for file in &files {
            let text = std::fs::read_to_string(file).unwrap();
            for opener in ["program(\"", ".read(\""] {
                for (at, _) in text.match_indices(opener) {
                    let rest = &text[at + opener.len()..];
                    let Some(end) = rest.find("\")") else {
                        continue;
                    };
                    let name = &rest[..end];
                    if !name.is_empty()
                        && name
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                    {
                        named.insert((name.to_string(), file.clone()));
                    }
                }
            }
        }
        assert!(
            named.len() > 50,
            "the scan found only {} lookups; it has stopped matching the tree",
            named.len()
        );
        for (name, file) in &named {
            assert!(
                declared.iter().any(|d| d == name) || is_built_elsewhere(name),
                "{} looks up `{name}` by name, and no [[bin]] in components/ or fixtures/ builds it",
                file.display()
            );
        }
    }
}
