//! **`cargo xtask coverage`**: which of the kernel's, the system suite's and their EL0 programs'
//! lines and regions the aarch64, riscv64 and x86_64 test images reach.
//!
//! Milestone 781 (measure kernel and service coverage under QEMU), ruled 2026-10-27 (UTC): build the
//! test kernel and the crates it links with `-C instrument-coverage`, link `minicov` (the LLVM
//! profiling runtime without a libc) behind the kernel's `coverage` feature, and let the kernel
//! write its counters to a file on the host through semihosting (aarch64 and riscv64) or the
//! chunked debug console stream (x86_64) as the image exits. This command builds the kernel's
//! unit-test image and the whole-system test image for each architecture in a target directory of
//! its own under `target/kernel-coverage/<arch>/` (so the ordinary build cache is not invalidated),
//! boots each under `helpers/qemu-bounded.sh`, merges the profiles, and turns them into a report
//! per architecture: an HTML report `helpers/error_paths.py` reads, and an lcov file. On x86_64 the
//! guest writes one framed stream and this command splits it into the kernel profile and the
//! program profiles. Under coverage the EL0 programs in `components` and `fixtures` are
//! instrumented too: the kernel dumps each live program's counters at the end of its boot, and
//! this command merges their profiles into the same report.
//! See nifeos/record:notes/kernel-coverage.md.
//!
//! Name: provisional, minted 2026-10-27 (UTC) by the lane for milestone 781.
//!
//! # BUGS
//!
//! - Std programs, `ext4_server`, `process_builder` children, C and foreign programs, and programs
//!   that ended before the end of the suite are not measured here.
//! - The compositor program is built from nifeos/display and is not measured.
//! - The programs run at `opt-level` `s` without LLVM inlining, so a coverage boot does not run
//!   the code of an ordinary debug build.
//! - The timetable's instances get 72 pages in place of 48.
//! - Once program profiles are merged in, `llvm-cov` warns that some functions have mismatched
//!   data. Each is a placeholder (hash 0) that the compiler writes for a function one object does
//!   not use. The function's real record comes from another object, and its counts are kept.
//! - During a coverage boot any EL0 program in the guest can open host files and run host commands
//!   with QEMU's privileges, so `cargo xtask coverage` runs only trees you would run on the host.
//! - `target/error-paths/measured.jsonl` holds the last architecture's records (x86_64); the
//!   per-architecture tables are in the transcript.
//! - On x86_64 the profiles share one stream, so a program whose dump thread dies mid-write makes
//!   the stream malformed and loses the kernel profile with it.
//! - The instrumented images get four times each test's tick budget, so a coverage run does not
//!   catch a test that is too slow.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

use crate::archive::{
    initial_ramdisk_path, riscv64_initial_ramdisk_path, x86_initial_ramdisk_path,
};
use crate::disk::disk_path;
use crate::host::{bin_elf, llvm_tool, run, workspace_root};
use crate::inbound::InboundProber;
use crate::scanout::ScanoutReferee;
use crate::suite::{
    ArchLegs, attach_test_leg_devices, build_suite_programs, kernel_test_elf_with,
    prepare_aarch64_images, prepare_riscv64_images, prepare_x86_64_images, watch_the_scanout,
};
use crate::{CONFINEMENT_ATTACKERS, RISCV64_TARGET, TARGET, X86_TARGET};

/// The three architectures this command measures, with each one's cargo target.
const ARCHES: [(&str, &str); 3] = [
    ("aarch64", TARGET),
    ("riscv64", RISCV64_TARGET),
    ("x86_64", X86_TARGET),
];

/// Where one architecture's instrumented build, profiles and report live.
fn out_dir(root: &Path, arch: &str) -> PathBuf {
    root.join("target/kernel-coverage").join(arch)
}

/// The directory under the target directory that holds each image's EL0 program profiles, laid out
/// as `target/kernel-coverage/<arch>/programs/<image>/<name>-<id>.profraw` where `<image>` is
/// `kernel-unit` or `system-tests`. Name provisional, minted 2026-12-27 (UTC) by
/// lane/5360-el0-program-coverage.
const PROGRAMS_DIRECTORY: &str = "programs";
/// The directory created empty before each image's boot and renamed to the image's directory after
/// it. Name provisional, minted 2026-12-27 (UTC) by lane/5360-el0-program-coverage.
const CURRENT_PROFILE_DIRECTORY: &str = "current";
/// The image directory name for the kernel's unit-test image. Name provisional, minted 2026-12-27
/// (UTC) by lane/5360-el0-program-coverage.
const KERNEL_UNIT_IMAGE_DIRECTORY: &str = "kernel-unit";
/// The image directory name for the whole-system test image. Name provisional, minted 2026-12-27
/// (UTC) by lane/5360-el0-program-coverage.
const SYSTEM_TESTS_IMAGE_DIRECTORY: &str = "system-tests";

/// One instrumented image: the cargo package to build, how the banner names it, the stem of the
/// profile it writes, the directory its EL0 program profiles are renamed to, and the bound on its
/// boot in seconds. The system suite boots every userspace program, so it gets the longer bound.
struct Image {
    package: &'static str,
    label: &'static str,
    profile_stem: &'static str,
    programs_dir: &'static str,
    bound_seconds: &'static str,
}

const IMAGES: [Image; 2] = [
    Image {
        package: "kernel",
        label: "kernel unit tests",
        profile_stem: "kernel-unit",
        programs_dir: KERNEL_UNIT_IMAGE_DIRECTORY,
        bound_seconds: "2400",
    },
    Image {
        package: "system_tests",
        label: "whole-system tests",
        profile_stem: "system-tests",
        programs_dir: SYSTEM_TESTS_IMAGE_DIRECTORY,
        bound_seconds: "3600",
    },
];

/// The profile path the guest writes for `image`: the raw framed stream on x86_64, the `.profraw`
/// itself on aarch64 and riscv64.
fn image_profile_path(out: &Path, arch: &str, image: &Image) -> PathBuf {
    let extension = if arch == "x86_64" { "bin" } else { "profraw" };
    out.join(format!("{}.{extension}", image.profile_stem))
}

/// The `.profraw` the kernel profile is reported from: the guest's own file on aarch64 and
/// riscv64, and the split-out kernel record on x86_64.
fn report_profile_path(out: &Path, image: &Image) -> PathBuf {
    out.join(format!("{}.profraw", image.profile_stem))
}

/// The suite legs for `arch`.
fn arch_legs(arch: &str) -> ArchLegs {
    match arch {
        "aarch64" => ArchLegs::AARCH64,
        "riscv64" => ArchLegs::RISCV64,
        "x86_64" => ArchLegs::X86_64,
        other => panic!("coverage: unknown architecture {other}"),
    }
}

/// Build `arch`'s images the way its test leg does.
fn prepare_arch_images(arch: &str) -> bool {
    match arch {
        "aarch64" => prepare_aarch64_images(),
        "riscv64" => prepare_riscv64_images(),
        "x86_64" => prepare_x86_64_images(),
        other => panic!("coverage: unknown architecture {other}"),
    }
}

/// Set the runner environment `arch`'s test leg sets.
fn set_runner_env(arch: &str) {
    let ramdisk = match arch {
        "aarch64" => initial_ramdisk_path(),
        "riscv64" => riscv64_initial_ramdisk_path(),
        "x86_64" => x86_initial_ramdisk_path(),
        other => panic!("coverage: unknown architecture {other}"),
    };
    // SAFETY: `set_var` became unsafe in edition 2024 because it races other threads. xtask is
    // single-threaded here: this runs on the main thread before the child that reads it is
    // spawned, and the only thread xtask ever starts (the transcript reader in swish_check_leg)
    // copies pipe bytes into a String and never touches the environment.
    unsafe {
        std::env::set_var("NIFE_INITIAL_RAMDISK", ramdisk);
        std::env::set_var("NIFE_DISK", disk_path());
        std::env::set_var("NIFE_NET", "1");
    }
    match arch {
        // SAFETY: as above. The system suite is told its runner owes every fixture, as the leg
        // tells it.
        "aarch64" => unsafe { std::env::set_var("NIFE_PCI_FIXTURES_REQUIRED", "1") },
        // SAFETY: as above. The x86_64 system suite is told its runner owes every fixture, as
        // the leg tells it.
        "x86_64" => unsafe { std::env::set_var("NIFE_X86_FIXTURES_REQUIRED", "1") },
        _ => {}
    }
}

/// Whether this run builds the EL0 programs and the kernel's EL0 dump instrumented
/// (`components/coverage`, `fixtures/coverage`). Only `cargo xtask coverage` sets it, and
/// `archive::build_programs` reads it. Name provisional, minted 2026-12-27 (UTC) by
/// lane/5360-el0-program-coverage.
pub(crate) static PROGRAM_COVERAGE: AtomicBool = AtomicBool::new(false);

/// What one run of the instrumented images produced.
struct ImageRuns {
    boots_passed: bool,
    expected_programs: u64,
    elfs: Vec<Option<String>>,
    profiles: Vec<PathBuf>,
}

/// Build, boot and report the images of all three architectures, and return whether every run
/// succeeded.
pub(crate) fn coverage() -> bool {
    let root = workspace_root();
    // SAFETY: `remove_var` is unsafe in edition 2024 because it races other threads. xtask is
    // single-threaded here, before any child is spawned.
    unsafe { std::env::remove_var("NIFE_ACCEL") };
    // The same userspace the suite packs, attackers included, so the images boot the tests they
    // would in `cargo xtask test`.
    CONFINEMENT_ATTACKERS.store(true, std::sync::atomic::Ordering::Relaxed);
    attach_test_leg_devices();
    PROGRAM_COVERAGE.store(true, std::sync::atomic::Ordering::Relaxed);
    for (arch, target) in ARCHES {
        if !coverage_arch(&root, arch, target) {
            return false;
        }
    }
    true
}

/// Build, boot and report one architecture's instrumented images, returning whether it succeeded.
fn coverage_arch(root: &Path, arch: &str, target: &str) -> bool {
    let out = out_dir(root, arch);
    let programs_root = out.join(PROGRAMS_DIRECTORY);
    let programs_current = programs_root.join(CURRENT_PROFILE_DIRECTORY);
    if !build_suite_programs(arch_legs(arch)) {
        return false;
    }

    // Both boots carry the same compiled-in directory, so each image gets its own directory by
    // creating this one empty before the boot and renaming it after.
    if programs_root.exists() {
        let _ = std::fs::remove_dir_all(&programs_root);
    }
    let absolute_current =
        std::path::absolute(&programs_current).unwrap_or_else(|_| programs_current.clone());
    // SAFETY: `set_var` is unsafe in edition 2024 because it races other threads. xtask is
    // single-threaded here, before any child is spawned. The host directory each instrumented
    // program writes its profile into; `components/build.rs` and `fixtures/build.rs` forward it
    // and re-run when it changes.
    unsafe {
        std::env::set_var("NIFE_PROGRAM_COVERAGE_DIRECTORY", &absolute_current);
    }
    if !prepare_arch_images(arch) {
        return false;
    }
    set_runner_env(arch);
    if let Err(e) = std::fs::create_dir_all(&out) {
        eprintln!("coverage: cannot create {}: {e}", out.display());
        return false;
    }

    let saved = set_instrumentation(arch);
    let out_str = out.display().to_string();
    let mut runs = ImageRuns {
        boots_passed: true,
        expected_programs: 0,
        elfs: Vec::new(),
        profiles: Vec::new(),
    };
    for image in &IMAGES {
        run_image(
            root,
            arch,
            target,
            &out,
            &programs_root,
            &programs_current,
            image,
            &out_str,
            &mut runs,
        );
    }
    restore_instrumentation(&saved);

    let program_profiles = collect_program_profiles(&programs_root);
    report_coverage_succeeds(root, &out, target, &programs_root, &program_profiles, &runs)
}

/// **Save the instrumentation variables and set them for `arch`**, returning the saved values so
/// [`restore_instrumentation`] can put them back. Name provisional.
///
/// Name: provisional, minted 2026-12-30 (UTC) by lane/5361-riscv64-x86_64-coverage.
fn set_instrumentation(arch: &str) -> Vec<(&'static str, Option<std::ffi::OsString>)> {
    // Saved so the next architecture's `build_suite_programs` and `prepare_arch_images` build
    // uninstrumented std programs and file servers. An empty `RUSTFLAGS` would still replace the
    // target's configured flags, so an unset variable is removed rather than set empty.
    let saved: Vec<(&str, Option<std::ffi::OsString>)> = [
        "RUSTFLAGS",
        "CARGO_INCREMENTAL",
        "CFLAGS_riscv64imac_unknown_none_elf",
        "CFLAGS_x86_64_unknown_none",
    ]
    .into_iter()
    .map(|name| (name, std::env::var_os(name)))
    .collect();

    // SAFETY: `set_var` is unsafe in edition 2024 because it races other threads. xtask is
    // single-threaded here, before any child is spawned. Instrument both images and every crate
    // they link. Set only now, after the userspace archive is built: nothing built before this
    // line is instrumented. The explicit `--target` below keeps build scripts and proc macros
    // uninstrumented. Incremental builds are off because cargo splits a crate into extra objects
    // that the linker drops when nothing refers to them, taking their coverage records out of the
    // report in an ordinary clone.
    //
    // `RUSTFLAGS` replaces the target's configured flags (finding 3 of nifeos/nife#5350), so
    // x86_64 repeats the one that configures it: `relocation-model=static`.
    let rustflags = if arch == "x86_64" {
        "-C instrument-coverage -Zno-profiler-runtime -C relocation-model=static"
    } else {
        "-C instrument-coverage -Zno-profiler-runtime"
    };
    // SAFETY: as above.
    unsafe {
        std::env::set_var("RUSTFLAGS", rustflags);
        std::env::set_var("CARGO_INCREMENTAL", "0");
        if arch == "riscv64" {
            // The kernel is linked high, and `minicov`'s C objects need the same code model as the
            // Rust ones.
            std::env::set_var("CFLAGS_riscv64imac_unknown_none_elf", "-mcmodel=medany");
        }
        if arch == "x86_64" {
            // `minicov`'s C objects run in ring 0, where an interrupt pushes its frame on the
            // current stack, and `cc` does not take the red zone setting from the target.
            std::env::set_var("CFLAGS_x86_64_unknown_none", "-mno-red-zone");
        }
    }
    saved
}

/// **Restore the instrumentation variables**, removing each that was unset before. Name
/// provisional.
///
/// Name: provisional, minted 2026-12-30 (UTC) by lane/5361-riscv64-x86_64-coverage.
fn restore_instrumentation(saved: &[(&'static str, Option<std::ffi::OsString>)]) {
    // SAFETY: `set_var` and `remove_var` are unsafe in edition 2024 because they race other
    // threads. xtask is single-threaded here, and the child that read them has already exited.
    unsafe {
        for (name, value) in saved {
            match value {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
    }
}

/// **Build, boot and record one instrumented image of `arch`.** Name provisional.
///
/// Name: provisional, minted 2026-12-30 (UTC) by lane/5361-riscv64-x86_64-coverage.
#[allow(clippy::too_many_arguments)]
fn run_image(
    root: &Path,
    arch: &str,
    target: &str,
    out: &Path,
    programs_root: &Path,
    programs_current: &Path,
    image: &Image,
    out_str: &str,
    runs: &mut ImageRuns,
) {
    let profile = image_profile_path(out, arch, image);
    let report = report_profile_path(out, image);
    // On x86_64 these are two files, and an earlier run's `.profraw` must not be reported as this
    // run's.
    let _ = std::fs::remove_file(&profile);
    let _ = std::fs::remove_file(&report);
    let absolute_profile = std::path::absolute(&profile).unwrap_or_else(|_| profile.clone());
    // SAFETY: `set_var` is unsafe in edition 2024 because it races other threads. xtask is
    // single-threaded here, before any child is spawned. The host path the kernel's channel
    // writes; `kernel/build.rs` reads it and re-runs when it changes, before that image's cargo
    // call.
    unsafe { std::env::set_var("NIFE_COVERAGE_PROFILE", &absolute_profile) };
    eprintln!(
        "--- {} {arch}, instrumented (QEMU, bounded to {} s) ---",
        image.label, image.bound_seconds
    );
    let elf = kernel_test_elf_with(
        image.package,
        target,
        "coverage",
        &["--features", "coverage", "--target-dir", out_str],
    );
    let mut booted = false;
    if let Some(elf) = &elf {
        let _ = std::fs::remove_dir_all(programs_current);
        let prepared = match std::fs::create_dir_all(programs_current) {
            Ok(()) => true,
            Err(e) => {
                eprintln!(
                    "coverage: cannot create {}: {e}",
                    programs_current.display()
                );
                false
            }
        };
        if prepared {
            let (passed, dumped) = boot_image(root, arch, image, elf);
            booted = passed;
            if !passed {
                eprintln!(
                    "coverage: the instrumented {} image did not pass; reporting what it covered",
                    image.label
                );
            }
            match dumped {
                Some(count) => runs.expected_programs += count,
                None => {
                    eprintln!(
                        "coverage: the instrumented {} image printed no coverage: <n> live programs dumped line",
                        image.label
                    );
                    runs.boots_passed = false;
                }
            }
            if arch == "x86_64" && !split_x86_stream(&profile, &report, programs_current) {
                booted = false;
            }
            if programs_current.exists() {
                let destination = programs_root.join(image.programs_dir);
                if let Err(e) = std::fs::rename(programs_current, &destination) {
                    eprintln!(
                        "coverage: cannot rename {} to {}: {e}",
                        programs_current.display(),
                        destination.display()
                    );
                    runs.boots_passed = false;
                }
            }
        } else {
            runs.boots_passed = false;
        }
    }
    if !booted {
        runs.boots_passed = false;
    }
    if arch == "x86_64" {
        if report.is_file() && report.metadata().map(|m| m.len()).unwrap_or(0) > 0 {
            runs.profiles.push(report);
        }
    } else if profile.is_file() && profile.metadata().map(|m| m.len()).unwrap_or(0) > 0 {
        runs.profiles.push(profile);
    }
    runs.elfs.push(elf);
}

/// Collect every nonempty program profile file one directory below `programs_root`, sorted.
fn collect_program_profiles(programs_root: &Path) -> Vec<PathBuf> {
    let mut program_profiles: Vec<PathBuf> = Vec::new();
    if let Ok(images) = std::fs::read_dir(programs_root) {
        for image_entry in images.flatten() {
            let image_dir = image_entry.path();
            if !image_dir.is_dir() {
                continue;
            }
            if let Ok(files) = std::fs::read_dir(&image_dir) {
                for file_entry in files.flatten() {
                    let file_path = file_entry.path();
                    if file_path.extension().and_then(|ext| ext.to_str()) != Some("profraw") {
                        continue;
                    }
                    if file_entry.metadata().map(|m| m.len() > 0).unwrap_or(false) {
                        program_profiles.push(file_path);
                    }
                }
            }
        }
    }
    program_profiles.sort();
    program_profiles
}

/// Check the shortfall and profiles, merge and report them, and return whether coverage succeeded.
fn report_coverage_succeeds(
    root: &Path,
    out: &Path,
    target: &str,
    programs_root: &Path,
    program_profiles: &[PathBuf],
    runs: &ImageRuns,
) -> bool {
    let Some(profdata) = llvm_tool("llvm-profdata") else {
        return false;
    };
    let mut found = 0u64;
    for program_profile in program_profiles {
        if profile_function_count(&profdata, program_profile).unwrap_or(0) > 0 {
            found += 1;
        } else {
            eprintln!(
                "coverage: the program profile {} holds no functions",
                program_profile.display()
            );
        }
    }
    let mut shortfall = false;
    if found < runs.expected_programs {
        eprintln!(
            "coverage: shortfall: the kernel counted {} live programs dumped but {found} program profile(s) with counters arrived under {}",
            runs.expected_programs,
            programs_root.display()
        );
        shortfall = true;
    }

    let mut present_profiles: Vec<PathBuf> = Vec::new();
    let mut objects: Vec<PathBuf> = Vec::new();
    let mut missing: Vec<&str> = Vec::new();
    for (image, elf) in IMAGES.iter().zip(&runs.elfs) {
        let profile = report_profile_path(out, image);
        if runs.profiles.iter().any(|p| p == &profile) {
            present_profiles.push(profile);
            if let Some(elf) = elf {
                objects.push(PathBuf::from(elf));
            }
        } else {
            missing.push(image.label);
        }
    }

    let mut program_objects_seen: Vec<String> = Vec::new();
    for program_profile in program_profiles {
        let Some(file_name) = program_profile.file_name().and_then(|name| name.to_str()) else {
            eprintln!(
                "coverage: cannot read the file name of {}",
                program_profile.display()
            );
            return false;
        };
        let Some(name) = coverage_wire::program_name_from_profile(file_name) else {
            eprintln!(
                "coverage: cannot read a program name from {file_name}; expected <name>-<id>.profraw"
            );
            return false;
        };
        if program_objects_seen.iter().any(|seen| seen == name) {
            continue;
        }
        let elf = bin_elf(name, target);
        if !Path::new(&elf).is_file() {
            eprintln!("coverage: the ELF for program {name} is missing at {elf}");
            return false;
        }
        program_objects_seen.push(name.to_string());
        objects.push(PathBuf::from(elf));
    }
    present_profiles.extend(program_profiles.iter().cloned());

    if present_profiles.is_empty() {
        eprintln!(
            "coverage: no profile in {}; the images exited without writing one",
            out.display()
        );
        return false;
    }
    let profile_refs: Vec<&Path> = present_profiles.iter().map(PathBuf::as_path).collect();
    let object_refs: Vec<&Path> = objects.iter().map(PathBuf::as_path).collect();
    let reported = report(root, out, &profile_refs, &object_refs);
    if !missing.is_empty() {
        eprintln!(
            "coverage: no profile from the {} image; reported on the profile(s) present",
            missing.join(" and ")
        );
    }
    reported && runs.boots_passed && missing.is_empty() && !shortfall
}

/// Boot one instrumented image under the bounded runner. The whole-system image starts the two
/// host-side actors the unfiltered suite leg starts, because its tests wait on them: the referee
/// sets `NIFE_GPU_MON` and presses the key the keyboard test waits for, and the prober sets
/// `NIFE_HOSTFWD_PORT`. The x86_64 runner carries no `hostfwd`, so it gets no prober; see
/// `xtask/src/scanout.rs`'s `cargo_test_with_scanout_only`. The kernel image starts neither and
/// passes on the child's exit status.
fn boot_image(root: &Path, arch: &str, image: &Image, elf: &str) -> (bool, Option<u64>) {
    let system_tests = image.package == "system_tests";
    // Both are constructed before the child and before any thread, because the runner reads their
    // environment.
    let referee = system_tests.then(|| ScanoutReferee::new(arch));
    let mut prober = (system_tests && arch != "x86_64").then(|| InboundProber::new(arch));
    let runner = format!("helpers/qemu-runner-{arch}.sh");
    let (running, watcher) = watch_the_scanout(referee);
    let (child_ok, dumped) = match Command::new(root.join("helpers/qemu-bounded.sh"))
        .args([image.bound_seconds, runner.as_str(), elf])
        .current_dir(root)
        .stdout(std::process::Stdio::piped())
        .spawn()
    {
        Ok(mut child) => {
            let reader = child.stdout.take().map(|stdout| {
                let lines = crate::soak::console_lines(stdout);
                std::thread::spawn(move || {
                    let mut last = None;
                    while let Ok(line) = lines.recv() {
                        println!("{line}");
                        if let Some(count) = parsed_dumped_count(&line) {
                            last = Some(count);
                        }
                    }
                    last
                })
            });
            let ok = child.wait().map(|status| status.success()).unwrap_or(false);
            let dumped = reader.and_then(|handle| handle.join().ok()).flatten();
            (ok, dumped)
        }
        Err(e) => {
            eprintln!("coverage: cannot start the bounded runner: {e}");
            (false, None)
        }
    };
    // Stopped and collected on every image: a green run prints the prober's trace too.
    running.store(false, std::sync::atomic::Ordering::Relaxed);
    let scanout_ok = match watcher.join() {
        Ok(Some(referee)) => referee.report(false),
        Ok(None) => true,
        Err(_) => {
            eprintln!("coverage: the scanout referee panicked");
            false
        }
    };
    let inbound_ok = prober.take().is_none_or(|prober| prober.report(false));
    (child_ok && scanout_ok && inbound_ok, dumped)
}

/// **Split the x86_64 framed profile stream into the kernel profile and the program profiles**,
/// writing each record's payload to the file its record name names. False when the stream is
/// malformed or names a profile the report cannot use.
fn split_x86_stream(stream: &Path, kernel_profile: &Path, programs_current: &Path) -> bool {
    let bytes = match std::fs::read(stream) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("coverage: cannot read {}: {e}", stream.display());
            return false;
        }
    };
    let kernel_name = kernel_profile.file_name().and_then(|name| name.to_str());
    let mut seen_kernel = false;
    let mut at = 0usize;
    while at < bytes.len() {
        let Some((name, rest)) = coverage_wire::decode_record_header(&bytes[at..]) else {
            eprintln!(
                "coverage: the x86_64 profile stream {} is malformed: bad record header at byte {at}",
                stream.display()
            );
            return false;
        };
        at = bytes.len() - rest.len();
        let mut payload = Vec::new();
        loop {
            let Some((chunk, rest)) = coverage_wire::decode_chunk(&bytes[at..]) else {
                eprintln!(
                    "coverage: the x86_64 profile stream {} is malformed: truncated chunk at byte {at}",
                    stream.display()
                );
                return false;
            };
            at = bytes.len() - rest.len();
            if chunk.is_empty() {
                break;
            }
            payload.extend_from_slice(chunk);
        }
        let destination = if Some(name) == kernel_name {
            seen_kernel = true;
            kernel_profile.to_path_buf()
        } else if coverage_wire::program_name_from_profile(name).is_some() {
            programs_current.join(name)
        } else {
            eprintln!(
                "coverage: the x86_64 profile stream {} names an invalid program profile {name}",
                stream.display()
            );
            return false;
        };
        if let Err(e) = std::fs::write(&destination, &payload) {
            eprintln!("coverage: cannot write {}: {e}", destination.display());
            return false;
        }
    }
    if !seen_kernel {
        eprintln!(
            "coverage: the x86_64 profile stream {} holds no kernel profile",
            stream.display()
        );
        return false;
    }
    true
}

/// **The live-program count a kernel printed**, from a line of the form
/// `coverage: <n> live programs dumped`, tolerating a trailing `\r`.
fn parsed_dumped_count(line: &str) -> Option<u64> {
    let line = line.strip_suffix('\r').unwrap_or(line);
    let count = line
        .strip_prefix("coverage: ")?
        .strip_suffix(" live programs dumped")?;
    if count.is_empty() || !count.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    count.parse().ok()
}

/// **How many functions `llvm-profdata show` reports in `profile`**, or `None` when the tool fails.
///
/// Name: provisional, minted 2026-12-28 (UTC) by lane/5360-el0-program-coverage.
fn profile_function_count(profdata: &str, profile: &Path) -> Option<u64> {
    let output = Command::new(profdata)
        .arg("show")
        .arg(profile)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let shown = String::from_utf8(output.stdout).ok()?;
    parsed_function_count(&shown)
}

/// **The `Total functions: <n>` count in `llvm-profdata show` output**, or `None` when absent.
///
/// Name: provisional, minted 2026-12-28 (UTC) by lane/5360-el0-program-coverage.
fn parsed_function_count(shown: &str) -> Option<u64> {
    shown.lines().find_map(|line| {
        line.trim()
            .strip_prefix("Total functions: ")
            .and_then(|count| count.trim().parse().ok())
    })
}

/// Merge the profiles, render the HTML and lcov reports, and run `helpers/error_paths.py` on the
/// HTML. `objects` is every ELF whose source belongs in the report: the two images, and later each
/// program's unstripped ELF. The regions are the ones `cargo llvm-cov` reports for the host crates,
/// because both ask `llvm-cov` for the same thing of the same compiler's mapping.
fn report(root: &Path, out: &Path, profiles: &[&Path], objects: &[&Path]) -> bool {
    let (Some(profdata), Some(llvm_cov)) = (llvm_tool("llvm-profdata"), llvm_tool("llvm-cov"))
    else {
        return false;
    };
    let merged = out.join("merged.profdata");
    let html: PathBuf = out.join("html");
    let lcov = out.join("lcov.info");
    // Code the kernel links from outside the tree is not the kernel's coverage.
    let ignore = "--ignore-filename-regex=(/\\.cargo/(registry|git)/|/rustlib/)";
    let _ = std::fs::remove_dir_all(&html);

    let mut merge_args: Vec<String> = vec![
        "merge".to_string(),
        "-sparse".to_string(),
        "-o".to_string(),
        merged.display().to_string(),
    ];
    merge_args.extend(profiles.iter().map(|p| p.display().to_string()));
    let merge_refs: Vec<&str> = merge_args.iter().map(String::as_str).collect();
    if !run(&profdata, &merge_refs) {
        return false;
    }

    let mut show_args: Vec<String> = vec![
        "show".to_string(),
        "-format=html".to_string(),
        "-show-instantiations=false".to_string(),
        ignore.to_string(),
        format!("-instr-profile={}", merged.display()),
        format!("-output-dir={}", html.display()),
    ];
    show_args.extend(objects.iter().map(|o| format!("-object={}", o.display())));
    let show_refs: Vec<&str> = show_args.iter().map(String::as_str).collect();
    if !run(&llvm_cov, &show_refs) || !export_lcov(&llvm_cov, ignore, &merged, objects, &lcov) {
        return false;
    }
    eprintln!("==> lcov: {}", lcov.display());
    eprintln!("==> html: {}/index.html", html.display());
    run_in(
        root,
        "python3",
        &["helpers/error_paths.py", &html.display().to_string()],
    )
}

/// `llvm-cov export -format=lcov`, written to `lcov`.
fn export_lcov(
    llvm_cov: &str,
    ignore: &str,
    merged: &Path,
    objects: &[&Path],
    lcov: &Path,
) -> bool {
    let mut args: Vec<String> = vec![
        "export".to_string(),
        "-format=lcov".to_string(),
        ignore.to_string(),
        format!("-instr-profile={}", merged.display()),
    ];
    args.extend(objects.iter().map(|o| format!("-object={}", o.display())));
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let exported = Command::new(llvm_cov).args(&arg_refs).output();
    match exported {
        Ok(o) if o.status.success() => std::fs::write(lcov, o.stdout).is_ok(),
        Ok(o) => {
            eprintln!(
                "coverage: llvm-cov export failed: {}",
                String::from_utf8_lossy(&o.stderr)
            );
            false
        }
        Err(e) => {
            eprintln!("coverage: cannot run llvm-cov: {e}");
            false
        }
    }
}

/// Run `program` with `root` as its working directory.
fn run_in(root: &Path, program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .current_dir(root)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{parsed_dumped_count, parsed_function_count, split_x86_stream};

    fn record(name: &str, chunks: &[&[u8]]) -> Vec<u8> {
        let mut buffer = [0u8; 132];
        let header = coverage_wire::encode_record_header(name, &mut buffer).unwrap();
        let mut bytes = header.to_vec();
        for chunk in chunks {
            bytes.extend_from_slice(&coverage_wire::chunk_header(chunk.len()).unwrap());
            bytes.extend_from_slice(chunk);
        }
        bytes.extend_from_slice(&[0, 0, 0, 0]);
        bytes
    }

    fn temporary_directory(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nife-coverage-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn split_x86_stream_writes_the_kernel_and_program_profiles() {
        let dir = temporary_directory("split-ok");
        let stream = dir.join("kernel-unit.bin");
        let kernel = dir.join("kernel-unit.profraw");
        let programs = dir.join("programs");
        std::fs::create_dir_all(&programs).unwrap();
        let mut bytes = record("kernel-unit.profraw", &[b"kernel-profile"]);
        bytes.extend_from_slice(&record("clock-12.profraw", &[b"clock-"]));
        bytes.extend_from_slice(&record("net-7.profraw", &[b"ne", b"t-7"]));
        std::fs::write(&stream, &bytes).unwrap();
        assert!(split_x86_stream(&stream, &kernel, &programs));
        assert_eq!(std::fs::read(&kernel).unwrap(), b"kernel-profile");
        assert_eq!(
            std::fs::read(programs.join("clock-12.profraw")).unwrap(),
            b"clock-"
        );
        assert_eq!(
            std::fs::read(programs.join("net-7.profraw")).unwrap(),
            b"net-7"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn split_x86_stream_refuses_malformed_streams() {
        let dir = temporary_directory("split-bad");
        let kernel = dir.join("kernel-unit.profraw");
        let programs = dir.join("programs");
        std::fs::create_dir_all(&programs).unwrap();

        let truncated_header = dir.join("truncated-header.bin");
        std::fs::write(&truncated_header, [1u8, 0, 0]).unwrap();
        assert!(!split_x86_stream(&truncated_header, &kernel, &programs));

        let truncated_chunk = dir.join("truncated-chunk.bin");
        let mut buffer = [0u8; 132];
        let mut bytes = coverage_wire::encode_record_header("clock-12.profraw", &mut buffer)
            .unwrap()
            .to_vec();
        bytes.extend_from_slice(&[5, 0, 0, 0, b'a']);
        std::fs::write(&truncated_chunk, &bytes).unwrap();
        assert!(!split_x86_stream(&truncated_chunk, &kernel, &programs));

        let slash_name = dir.join("slash-name.bin");
        let name = b"a/b.profraw";
        let mut bytes = (name.len() as u32).to_le_bytes().to_vec();
        bytes.extend_from_slice(name);
        bytes.extend_from_slice(&[0, 0, 0, 0]);
        std::fs::write(&slash_name, &bytes).unwrap();
        assert!(!split_x86_stream(&slash_name, &kernel, &programs));

        let no_kernel = dir.join("no-kernel.bin");
        std::fs::write(&kernel, b"stale").unwrap();
        std::fs::write(&no_kernel, record("clock-12.profraw", &[b"clock"])).unwrap();
        assert!(!split_x86_stream(&no_kernel, &kernel, &programs));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parsed_dumped_count_reads_the_kernel_line() {
        assert_eq!(
            parsed_dumped_count("coverage: 12 live programs dumped"),
            Some(12)
        );
        assert_eq!(
            parsed_dumped_count("coverage: 12 live programs dumped\r"),
            Some(12)
        );
        assert_eq!(parsed_dumped_count("coverage: profile written"), None);
        assert_eq!(
            parsed_dumped_count("coverage: 12x live programs dumped"),
            None
        );
        assert_eq!(
            parsed_dumped_count("coverage: 0 live programs dumped"),
            Some(0)
        );
    }

    #[test]
    fn parsed_function_count_reads_the_total_line() {
        assert_eq!(
            parsed_function_count("Instrumentation level: Front-end\nTotal functions: 16888\n"),
            Some(16888)
        );
        assert_eq!(parsed_function_count("Total functions: 0\n"), Some(0));
        assert_eq!(
            parsed_function_count("Instrumentation level: Front-end\n"),
            None
        );
    }
}
