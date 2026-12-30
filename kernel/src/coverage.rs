//! Writes the kernel's and the EL0 programs' coverage counters to files on the host when a test
//! image exits.
//!
//! Built only with the `coverage` feature, by `cargo xtask coverage` (milestone 781 (measure kernel
//! and service coverage under QEMU)). The kernel and every crate it links are compiled with
//! `-C instrument-coverage`; this module hands the kernel's counters to `minicov`, the LLVM
//! profiling runtime without a libc, which serializes them in the `.profraw` format. The sink is a
//! file the host opens through semihosting on aarch64 and riscv64, or the chunked stream on x86_64
//! written to port `coverage_wire::X86_64_COVERAGE_PORT` and split by `cargo xtask coverage`, so no
//! allocator and no filesystem is involved. The host side (`llvm-profdata`, `llvm-cov`) is in
//! `xtask/src/coverage.rs`. See nifeos/record:notes/kernel-coverage.md.
//!
//! At the end of the boot [`dump_live_programs`] starts one dump thread for each live instrumented
//! EL0 program, one at a time. Start word 0 is [`coverage_wire::DUMP_MAGIC`] and start word 1 is
//! the process id for a process, or the thread id for a kernel-loaded single-thread program (the
//! only unique id that program has), forming `programs/<image>/<name>-<id>.profraw`.
//!
//! Name: provisional, minted 2026-10-27 (UTC) by the lane for milestone 781.

//! # BUGS
//!
//! - EL0-built `process_builder` programs are unmarked and are not measured.
//! - Programs that exited before the end of the boot are not measured.
//! - The std programs, `redoxfs_server` and `ext4_server` are built without instrumentation and
//!   are not measured.
//! - Foreign and C programs are not measured.
//! - The dump thread borrows the address space and never releases it: the boot ends by semihosting
//!   exit after the dump.
//! - No boot today gives an instrumented space a process, so `ProcessPage::first_entry` and the
//!   dump of a multi-thread process have not run.

use core::sync::atomic::{AtomicBool, Ordering};

use crate::arch::semihosting::HostFile;

/// The host path of the profile, NUL-terminated for semihosting. `build.rs` sets it from
/// `NIFE_COVERAGE_PROFILE`, which `cargo xtask coverage` makes absolute. On x86_64 the guest
/// writes a framed stream to the debug console port and names the kernel record by file name,
/// which `build.rs` derives as `NIFE_COVERAGE_PROFILE_NAME`.
#[cfg(not(target_arch = "x86_64"))]
const PROFILE_PATH: &str = concat!(env!("NIFE_COVERAGE_PROFILE"), "\0");
#[cfg(target_arch = "x86_64")]
const PROFILE_PATH: &str = concat!(env!("NIFE_COVERAGE_PROFILE_NAME"), "\0");

/// Set by the first dump. A panic while dumping exits again, and must not dump again.
static DUMPED: AtomicBool = AtomicBool::new(false);

/// A `.profraw` file on the host, written a chunk at a time.
struct Profile(HostFile);

impl minicov::CoverageWriter for Profile {
    fn write(&mut self, data: &[u8]) -> Result<(), minicov::CoverageWriteError> {
        if self.0.write(data) {
            Ok(())
        } else {
            Err(minicov::CoverageWriteError)
        }
    }
}

/// Write every counter to the host and print one line saying how it went. Runs once; a second call
/// returns at once.
pub(crate) fn dump() {
    if DUMPED.swap(true, Ordering::AcqRel) {
        return;
    }
    let Some(file) = HostFile::create(PROFILE_PATH) else {
        crate::println!("coverage: the host refused to create the profile");
        return;
    };
    let mut profile = Profile(file);
    // SAFETY: `capture_coverage` is not thread-safe. It runs once, from the exit path, and the
    // counters it reads are plain integers other cores may still bump, which skews a count by a
    // few and cannot corrupt the file.
    match unsafe { minicov::capture_coverage(&mut profile) } {
        Ok(()) => crate::println!("coverage: profile written"),
        Err(_) => crate::println!("coverage: the profile write failed"),
    }
}

/// **Dump every live instrumented EL0 program at the end of the boot**, one at a time.
///
/// Suspends each program's live threads, starts one dump thread that borrows the program's space
/// and enters its entry point with start word 0 [`coverage_wire::DUMP_MAGIC`] and start word 1 its
/// id, and waits for that thread to finish before the next target.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5360-el0-program-coverage.
pub(crate) fn dump_live_programs() {
    let mut cursor = 0usize;
    let mut dumped = 0u64;
    while let Some((slot, target)) = crate::sched::next_program_dump_target(cursor) {
        cursor = slot + 1;
        if !crate::user::space_is_instrumented(target.space) {
            continue;
        }
        let suspended = match target.process {
            Some(pid) => {
                let mut member_cursor = 0usize;
                let mut all = true;
                while let Some((member_slot, tid)) =
                    crate::sched::next_process_member(pid, member_cursor)
                {
                    member_cursor = member_slot + 1;
                    if crate::sched::suspend_thread_control_block(tid).is_err() {
                        all = false;
                        break;
                    }
                }
                all
            }
            None => crate::sched::suspend_thread_control_block(target.thread).is_ok(),
        };
        if !suspended {
            continue;
        }
        let finished = match target.process {
            Some(pid) => crate::sched::process_has_finished(pid),
            None => crate::sched::thread_has_finished(target.thread),
        };
        if finished {
            continue;
        }
        dumped += 1;
        if let Some(dump_tid) = crate::sched::spawn_dump_thread(
            target.space,
            target.entry,
            target.stack,
            [coverage_wire::DUMP_MAGIC, target.id, 0, 0],
        ) {
            while !crate::sched::thread_has_finished(dump_tid) {
                crate::sched::yield_now();
            }
        }
    }
    crate::println!("coverage: {dumped} live programs dumped");
}
