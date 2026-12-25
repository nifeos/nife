//! **`cargo xtask coverage`**: which of the kernel's and the system suite's lines and regions the
//! aarch64 test images reach.
//!
//! Milestone 781 (measure kernel and service coverage under QEMU), ruled 2026-10-27 (UTC): build the
//! test kernel and the crates it links with `-C instrument-coverage`, link `minicov` (the LLVM
//! profiling runtime without a libc) behind the kernel's `coverage` feature, and let the kernel
//! write its counters to a file on the host through semihosting as the image exits. This command
//! builds the kernel's unit-test image and the whole-system test image in one target directory of
//! its own (so the ordinary build cache is not invalidated), boots each under
//! `helpers/qemu-bounded.sh`, merges both profiles, and turns them into the report `script/coverage`
//! writes for the host crates: an HTML report `helpers/error_paths.py` reads, and an lcov file.
//! See nifeos/record:notes/kernel-coverage.md.
//!
//! Name: provisional, minted 2026-10-27 (UTC) by the lane for milestone 781.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::host::{llvm_tool, run, runner_env, workspace_root};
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

/// One instrumented image: the cargo package to build, how the banner names it, the profile it
/// writes, and the bound on its boot in seconds. The system suite boots every userspace program,
/// so it gets the longer bound.
struct Image {
    package: &'static str,
    label: &'static str,
    profile_name: &'static str,
    bound_seconds: &'static str,
}

const IMAGES: [Image; 2] = [
    Image {
        package: "kernel",
        label: "kernel unit tests",
        profile_name: "kernel-unit.profraw",
        bound_seconds: "2400",
    },
    Image {
        package: "system_tests",
        label: "whole-system tests",
        profile_name: "system-tests.profraw",
        bound_seconds: "3600",
    },
];

/// Build, boot and report both aarch64 images. True only when both boots passed, both profiles
/// are non-empty, and the report rendered; a failing boot still leaves its report. When only one
/// profile is present, the report covers it and the verdict is false, naming the missing image.
pub(crate) fn coverage() -> bool {
    let root = workspace_root();
    let out = root.join(OUT);

    // The same userspace the suite packs, attackers included, so the images boot the tests they
    // would in `cargo xtask test`.
    CONFINEMENT_ATTACKERS.store(true, std::sync::atomic::Ordering::Relaxed);
    // SAFETY: `set_var` and `remove_var` are unsafe in edition 2024 because they race other
    // threads. xtask is single-threaded here, before any child is spawned.
    unsafe { std::env::remove_var("NIFE_ACCEL") };
    // Coverage boots only the aarch64 images.
    if !build_suite_programs(ArchLegs::AARCH64) {
        return false;
    }
    attach_test_leg_devices();
    if !prepare_aarch64_images() {
        return false;
    }
    runner_env();

    if let Err(e) = std::fs::create_dir_all(&out) {
        eprintln!("coverage: cannot create {}: {e}", out.display());
        return false;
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

    let mut boots_passed = true;
    let mut elfs: Vec<Option<String>> = Vec::new();
    let mut profiles: Vec<PathBuf> = Vec::new();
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
            booted = boot_image(&root, image, elf);
            if !booted {
                eprintln!(
                    "coverage: the instrumented {} image did not pass; reporting what it covered",
                    image.label
                );
            }
        }
        if !booted {
            boots_passed = false;
        }
        if profile.is_file() && profile.metadata().map(|m| m.len()).unwrap_or(0) > 0 {
            profiles.push(profile);
        }
        elfs.push(elf);
    }

    let mut present_profiles: Vec<PathBuf> = Vec::new();
    let mut objects: Vec<PathBuf> = Vec::new();
    let mut missing: Vec<&str> = Vec::new();
    for (image, elf) in IMAGES.iter().zip(&elfs) {
        let profile = out.join(image.profile_name);
        if profiles.iter().any(|p| p == &profile) {
            present_profiles.push(profile);
            if let Some(elf) = elf {
                objects.push(PathBuf::from(elf));
            }
        } else {
            missing.push(image.label);
        }
    }
    if present_profiles.is_empty() {
        eprintln!(
            "coverage: no profile in {}; the images exited without writing one",
            out.display()
        );
        return false;
    }
    let profile_refs: Vec<&Path> = present_profiles.iter().map(PathBuf::as_path).collect();
    let object_refs: Vec<&Path> = objects.iter().map(PathBuf::as_path).collect();
    let reported = report(&root, &out, &profile_refs, &object_refs);
    if !missing.is_empty() {
        eprintln!(
            "coverage: no profile from the {} image; reported on the profile(s) present",
            missing.join(" and ")
        );
    }
    reported && boots_passed && missing.is_empty()
}

/// Boot one instrumented image under the bounded runner. The whole-system image starts the two
/// host-side actors the unfiltered suite leg starts, because its tests wait on them: the referee
/// sets `NIFE_GPU_MON` and presses the key the keyboard test waits for, and the prober sets
/// `NIFE_HOSTFWD_PORT`. The kernel image starts neither and passes on the child's exit status.
fn boot_image(root: &Path, image: &Image, elf: &str) -> bool {
    let system_tests = image.package == "system_tests";
    // Both are constructed before the child and before any thread, because the runner reads their
    // environment.
    let referee = system_tests.then(|| ScanoutReferee::new("aarch64"));
    let mut prober = system_tests.then(|| InboundProber::new("aarch64"));
    let (running, watcher) = watch_the_scanout(referee);
    let child_ok = Command::new(root.join("helpers/qemu-bounded.sh"))
        .args([image.bound_seconds, "helpers/qemu-runner-aarch64.sh", elf])
        .current_dir(root)
        .status()
        .map(|s| s.success())
        .unwrap_or_else(|e| {
            eprintln!("coverage: cannot start the bounded runner: {e}");
            false
        });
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
    child_ok && scanout_ok && inbound_ok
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
