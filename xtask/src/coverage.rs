//! **`cargo xtask coverage`**: which of the kernel's, the system suite's and their EL0 programs'
//! lines and regions the aarch64 test images reach.
//!
//! Milestone 781 (measure kernel and service coverage under QEMU), ruled 2026-10-27 (UTC): build the
//! test kernel and the crates it links with `-C instrument-coverage`, link `minicov` (the LLVM
//! profiling runtime without a libc) behind the kernel's `coverage` feature, and let the kernel
//! write its counters to a file on the host through semihosting as the image exits. This command
//! builds the kernel's unit-test image and the whole-system test image in one target directory of
//! its own (so the ordinary build cache is not invalidated), boots each under
//! `helpers/qemu-bounded.sh`, merges both profiles, and turns them into the report `script/coverage`
//! writes for the host crates: an HTML report `helpers/error_paths.py` reads, and an lcov file.
//! Under coverage the EL0 programs in `components` and `fixtures` are instrumented too: the kernel
//! dumps each live program's counters at the end of its boot, and this command merges their
//! profiles into the same report.
//! See nifeos/record:notes/kernel-coverage.md.
//!
//! Name: provisional, minted 2026-10-27 (UTC) by the lane for milestone 781.
//!
//! # BUGS
//!
//! - Std programs, `redoxfs_server`, `ext4_server`, `process_builder` children, C and foreign
//!   programs, programs that ended before the end of the suite, and the other two architectures
//!   are not measured here.
//! - The compositor program is built from nifeos/display and is not measured.
//! - The programs run at `opt-level` `s` without LLVM inlining, so a coverage boot does not run
//!   the code of an ordinary debug build.
//! - The timetable's instances get 72 pages in place of 48.
//! - Once program profiles are merged in, `llvm-cov` warns that some functions have mismatched
//!   data. Each is a placeholder (hash 0) that the compiler writes for a function one object does
//!   not use. The function's real record comes from another object, and its counts are kept.
//! - During a coverage boot any EL0 program in the guest can open host files and run host commands
//!   with QEMU's privileges, so `cargo xtask coverage` runs only trees you would run on the host.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

use crate::host::{bin_elf, llvm_tool, run, runner_env, workspace_root};
use crate::inbound::InboundProber;
use crate::scanout::ScanoutReferee;
use crate::suite::{
    ArchLegs, attach_test_leg_devices, build_suite_programs, kernel_test_elf_with,
    prepare_aarch64_images, watch_the_scanout,
};
use crate::{CONFINEMENT_ATTACKERS, TARGET};

/// Where the instrumented build, the profiles and the reports live, relative to the repository
/// root. One target directory holds both images, and each profile lands beside the build.
const OUT: &str = "target/kernel-coverage/aarch64";

/// The directory under the target directory that holds each image's EL0 program profiles, laid out
/// as `target/kernel-coverage/aarch64/programs/<image>/<name>-<id>.profraw` where `<image>` is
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

/// One instrumented image: the cargo package to build, how the banner names it, the profile it
/// writes, the directory its EL0 program profiles are renamed to, and the bound on its boot in
/// seconds. The system suite boots every userspace program, so it gets the longer bound.
struct Image {
    package: &'static str,
    label: &'static str,
    profile_name: &'static str,
    programs_dir: &'static str,
    bound_seconds: &'static str,
}

const IMAGES: [Image; 2] = [
    Image {
        package: "kernel",
        label: "kernel unit tests",
        profile_name: "kernel-unit.profraw",
        programs_dir: KERNEL_UNIT_IMAGE_DIRECTORY,
        bound_seconds: "2400",
    },
    Image {
        package: "system_tests",
        label: "whole-system tests",
        profile_name: "system-tests.profraw",
        programs_dir: SYSTEM_TESTS_IMAGE_DIRECTORY,
        bound_seconds: "3600",
    },
];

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

/// Build, boot and report both aarch64 images, and return whether the run succeeded.
pub(crate) fn coverage() -> bool {
    let root = workspace_root();
    let out = root.join(OUT);
    let programs_root = out.join(PROGRAMS_DIRECTORY);
    let programs_current = programs_root.join(CURRENT_PROFILE_DIRECTORY);
    if prepare_coverage_environment(&out, &programs_root, &programs_current).is_none() {
        return false;
    }
    let runs = run_instrumented_images(&root, &out, &programs_root, &programs_current);
    let program_profiles = collect_program_profiles(&programs_root);
    report_coverage_succeeds(&root, &out, &programs_root, &program_profiles, &runs)
}

/// Prepare the coverage build's environment and directories, returning `None` when a step fails.
fn prepare_coverage_environment(
    out: &Path,
    programs_root: &Path,
    programs_current: &Path,
) -> Option<()> {
    // The same userspace the suite packs, attackers included, so the images boot the tests they
    // would in `cargo xtask test`.
    CONFINEMENT_ATTACKERS.store(true, std::sync::atomic::Ordering::Relaxed);
    // SAFETY: `set_var` and `remove_var` are unsafe in edition 2024 because they race other
    // threads. xtask is single-threaded here, before any child is spawned.
    unsafe { std::env::remove_var("NIFE_ACCEL") };
    // Coverage boots only the aarch64 images.
    if !build_suite_programs(ArchLegs::AARCH64) {
        return None;
    }
    attach_test_leg_devices();

    // Both boots carry the same compiled-in directory, so each image gets its own directory by
    // creating this one empty before the boot and renaming it after.
    PROGRAM_COVERAGE.store(true, std::sync::atomic::Ordering::Relaxed);
    if programs_root.exists() {
        let _ = std::fs::remove_dir_all(programs_root);
    }
    let absolute_current =
        std::path::absolute(programs_current).unwrap_or_else(|_| programs_current.to_path_buf());
    // SAFETY: as above. The host directory each instrumented program writes its profile into;
    // `components/build.rs` and `fixtures/build.rs` forward it and re-run when it changes.
    unsafe {
        std::env::set_var("NIFE_PROGRAM_COVERAGE_DIRECTORY", &absolute_current);
    }
    if !prepare_aarch64_images() {
        return None;
    }
    runner_env();

    if let Err(e) = std::fs::create_dir_all(out) {
        eprintln!("coverage: cannot create {}: {e}", out.display());
        return None;
    }
    // SAFETY: as above. Instrument both images and every crate they link. Set only now, after the
    // userspace archive is built: nothing built before this line is instrumented. The explicit
    // `--target` below keeps build scripts and proc macros uninstrumented. Incremental builds are
    // off because cargo splits a crate into extra objects that the linker drops when nothing refers
    // to them, taking their coverage records out of the report in an ordinary clone.
    unsafe {
        std::env::set_var("RUSTFLAGS", "-C instrument-coverage -Zno-profiler-runtime");
        std::env::set_var("CARGO_INCREMENTAL", "0");
    }
    Some(())
}

/// Build and boot every instrumented image, returning what each produced.
fn run_instrumented_images(
    root: &Path,
    out: &Path,
    programs_root: &Path,
    programs_current: &Path,
) -> ImageRuns {
    let mut runs = ImageRuns {
        boots_passed: true,
        expected_programs: 0,
        elfs: Vec::new(),
        profiles: Vec::new(),
    };
    for image in &IMAGES {
        let profile = out.join(image.profile_name);
        let _ = std::fs::remove_file(&profile);
        // SAFETY: as above. The host path the kernel's semihosting write creates; `kernel/build.rs`
        // reads it and re-runs when it changes, before that image's cargo call.
        unsafe { std::env::set_var("NIFE_COVERAGE_PROFILE", &profile) };
        eprintln!(
            "--- {} aarch64, instrumented (QEMU, bounded to {} s) ---",
            image.label, image.bound_seconds
        );
        let elf = kernel_test_elf_with(
            image.package,
            TARGET,
            "coverage",
            &["--features", "coverage", "--target-dir", OUT],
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
                let (passed, dumped) = boot_image(root, image, elf);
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
        if profile.is_file() && profile.metadata().map(|m| m.len()).unwrap_or(0) > 0 {
            runs.profiles.push(profile);
        }
        runs.elfs.push(elf);
    }
    runs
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
        let profile = out.join(image.profile_name);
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
        let elf = bin_elf(name, TARGET);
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
/// `NIFE_HOSTFWD_PORT`. The kernel image starts neither and passes on the child's exit status.
fn boot_image(root: &Path, image: &Image, elf: &str) -> (bool, Option<u64>) {
    let system_tests = image.package == "system_tests";
    // Both are constructed before the child and before any thread, because the runner reads their
    // environment.
    let referee = system_tests.then(|| ScanoutReferee::new("aarch64"));
    let mut prober = system_tests.then(|| InboundProber::new("aarch64"));
    let (running, watcher) = watch_the_scanout(referee);
    let (child_ok, dumped) = match Command::new(root.join("helpers/qemu-bounded.sh"))
        .args([image.bound_seconds, "helpers/qemu-runner-aarch64.sh", elf])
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
    use super::{parsed_dumped_count, parsed_function_count};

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
