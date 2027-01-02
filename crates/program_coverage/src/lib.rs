//! **The entry point wrapper every `components` and `fixtures` program enters through, and the
//! EL0 (exception level 0) half of the coverage dump** (milestone 781 (measure kernel and service coverage under QEMU), part 2). Under the `coverage` feature an
//! instrumented program carries a marker the kernel finds at load time, and when the kernel
//! starts it again with the dump magic in start word 0 it writes its LLVM (Low Level Virtual
//! Machine) counters to the host through aarch64 or riscv64 EL0 semihosting or the x86_64 debug
//! console stream, and exits. Without the feature this is the same entry macro the runtime
//! provides, with nothing added.
//!
//! Name: provisional, minted 2026-12-27 (UTC) by lane/5360-el0-program-coverage.
//!
//! # EXAMPLES
//!
//! ```ignore
//! program_coverage::program_entry!(start);
//!
//! fn start(_arg0: u64, _arg1: u64, _arg2: u64) -> ! {
//!     user_mode_runtime::exit()
//! }
//! ```
//!
//! # BUGS
//!
//! - A program built at EL0 through `process_builder` is not measured: the kernel looks for the
//!   marker only in the images it loads itself.
//! - A program that exits, traps or panics before the end of the suite dumps nothing: the dump is
//!   requested only at the end of the boot.
//! - The std programs and `ext4_server` are built without instrumentation and are not measured.
//! - C and other foreign programs do not use `program_entry!` and are not measured.
//! - The compositor program is built from nifeos/display and is not measured.
//! - The programs run at `opt-level` `s` without LLVM inlining, so a coverage boot does not run
//!   the code of an ordinary debug build.
//! - The timetable's instances get 72 pages in place of 48.

#![no_std]

#[cfg(feature = "coverage")]
use core::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

pub use user_mode_runtime::ProgramEntry;

#[cfg(feature = "coverage")]
static DIRECTORY_POINTER: AtomicPtr<u8> = AtomicPtr::new(core::ptr::null_mut());
#[cfg(feature = "coverage")]
static DIRECTORY_LENGTH_BYTES: AtomicUsize = AtomicUsize::new(0);
#[cfg(feature = "coverage")]
static NAME_POINTER: AtomicPtr<u8> = AtomicPtr::new(core::ptr::null_mut());
#[cfg(feature = "coverage")]
static NAME_LENGTH_BYTES: AtomicUsize = AtomicUsize::new(0);

/// **Remember the host directory and this program's name for a later dump.**
///
/// Under the `coverage` feature, stores the two string pointers and lengths in private statics and
/// touches the marker so the linker keeps it in the image. Without the feature it does nothing.
///
/// # Safety
///
/// The two strings come from `env!` and `option_env!` literals in this crate's macro, so both
/// have static lifetime. They are stored before any program entry runs, and the dump thread reads
/// them only after this program's other threads are suspended.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5360-el0-program-coverage.
pub fn install(directory: &'static str, name: &'static str) {
    #[cfg(feature = "coverage")]
    {
        DIRECTORY_POINTER.store(directory.as_ptr().cast_mut(), Ordering::Relaxed);
        DIRECTORY_LENGTH_BYTES.store(directory.len(), Ordering::Relaxed);
        NAME_POINTER.store(name.as_ptr().cast_mut(), Ordering::Relaxed);
        NAME_LENGTH_BYTES.store(name.len(), Ordering::Relaxed);
        core::hint::black_box(&PROGRAM_COVERAGE_MARKER);
    }
    #[cfg(not(feature = "coverage"))]
    {
        let _ = (directory, name);
    }
}

/// Whether start word 0 asks this program to dump its coverage instead of running.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5360-el0-program-coverage.
pub fn is_dump_requested(word0: u64) -> bool {
    #[cfg(feature = "coverage")]
    {
        word0 == coverage_wire::DUMP_MAGIC
    }
    #[cfg(not(feature = "coverage"))]
    {
        let _ = word0;
        false
    }
}

/// **Write this program's coverage counters to the host and exit.**
///
/// Under the `coverage` feature, builds `<name>-<id>.profraw` in the stored directory, creates it
/// through this architecture's channel (aarch64 or riscv64 EL0 semihosting, or the x86_64 debug
/// console stream), captures coverage with `minicov`, closes the file and exits. Any refusal goes
/// straight to `user_mode_runtime::exit()`. Without the feature it exits at once.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5360-el0-program-coverage.
pub fn dump_and_exit(id: u64) -> ! {
    #[cfg(feature = "coverage")]
    {
        if let Some((directory, name)) = stored_strings() {
            let mut name_buffer = [0u8; 128];
            let mut path_buffer = [0u8; 512];
            if let Some(file_name) = coverage_wire::profile_name(name, id, &mut name_buffer)
                && let Some(path) = coverage_wire::path_for(directory, file_name, &mut path_buffer)
                && let Some(file) = channel::HostFile::create(path)
            {
                let mut writer = CoverageWriter(file);
                // SAFETY: `capture_coverage` is not thread-safe. This runs on the dump thread
                // while the program's other threads are suspended, and it reads counters whose
                // values are plain integers.
                let _ = unsafe { minicov::capture_coverage(&mut writer) };
            }
        }
        user_mode_runtime::exit()
    }
    #[cfg(not(feature = "coverage"))]
    {
        let _ = id;
        user_mode_runtime::exit()
    }
}

/// The program's marker, kept in `.rodata` so the kernel finds it in a loaded segment.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5360-el0-program-coverage.
#[cfg(feature = "coverage")]
#[used]
#[unsafe(no_mangle)]
pub static PROGRAM_COVERAGE_MARKER: [u8; 32] = coverage_wire::MARKER;

#[cfg(feature = "coverage")]
fn stored_strings() -> Option<(&'static str, &'static str)> {
    let directory_pointer = DIRECTORY_POINTER.load(Ordering::Relaxed);
    let directory_len = DIRECTORY_LENGTH_BYTES.load(Ordering::Relaxed);
    let name_pointer = NAME_POINTER.load(Ordering::Relaxed);
    let name_len = NAME_LENGTH_BYTES.load(Ordering::Relaxed);
    if directory_pointer.is_null() || directory_len == 0 || name_pointer.is_null() || name_len == 0
    {
        return None;
    }
    // SAFETY: `install` stored pointers to `'static` string literals with their matching lengths,
    // before any program entry ran, and the dump thread is the only reader.
    let directory = unsafe {
        core::str::from_utf8(core::slice::from_raw_parts(
            directory_pointer,
            directory_len,
        ))
        .ok()?
    };
    // SAFETY: as above for the program's name.
    let name =
        unsafe { core::str::from_utf8(core::slice::from_raw_parts(name_pointer, name_len)).ok()? };
    Some((directory, name))
}

#[cfg(feature = "coverage")]
struct CoverageWriter(channel::HostFile);

#[cfg(feature = "coverage")]
impl minicov::CoverageWriter for CoverageWriter {
    fn write(&mut self, data: &[u8]) -> Result<(), minicov::CoverageWriteError> {
        if self.0.write(data) {
            Ok(())
        } else {
            Err(minicov::CoverageWriteError)
        }
    }
}

/// **The process entry point, wrapped so an instrumented program can dump its coverage.**
///
/// The same shape as `user_mode_runtime::program_entry!`: a `fn(u64, u64, u64) -> !` or
/// `fn(u64, u64, u64, u64) -> !` entry, a `cfg(kani)` arm, and the x86_64 `_start` shim.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5360-el0-program-coverage.
#[macro_export]
macro_rules! program_entry {
    ($entry:path) => {
        /// The process entry point `program_entry!` writes, the symbol the link script's
        /// `ENTRY(_start)` reads.
        ///
        /// Name: provisional, minted 2026-12-27 (UTC) by lane/5360-el0-program-coverage.
        #[cfg(any(not(target_arch = "x86_64"), kani))]
        #[unsafe(no_mangle)]
        pub extern "C" fn _start(arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> ! {
            $crate::install(
                option_env!("NIFE_PROGRAM_COVERAGE_DIRECTORY").unwrap_or(""),
                env!("CARGO_BIN_NAME"),
            );
            if $crate::is_dump_requested(arg0) {
                $crate::dump_and_exit(arg1)
            }
            $crate::ProgramEntry::enter($entry, [arg0, arg1, arg2, arg3])
        }

        #[cfg(all(target_arch = "x86_64", not(kani)))]
        extern "C" fn __program_entry(arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> ! {
            $crate::install(
                option_env!("NIFE_PROGRAM_COVERAGE_DIRECTORY").unwrap_or(""),
                env!("CARGO_BIN_NAME"),
            );
            if $crate::is_dump_requested(arg0) {
                $crate::dump_and_exit(arg1)
            }
            $crate::ProgramEntry::enter($entry, [arg0, arg1, arg2, arg3])
        }

        #[cfg(all(target_arch = "x86_64", not(kani)))]
        ::core::arch::global_asm!(
            ".pushsection .text._start, \"ax\", @progbits",
            ".globl _start",
            "_start:",
            "call {entry}",
            "ud2",
            ".popsection",
            entry = sym __program_entry,
        );
    };
}

#[cfg(all(
    feature = "coverage",
    any(target_arch = "aarch64", target_arch = "riscv64")
))]
mod channel {
    //! A file on the host, opened and written through aarch64 or riscv64 EL0 semihosting.

    const OPEN_OPERATION: u64 = 0x01;
    const WRITE_OPERATION: u64 = 0x05;
    const CLOSE_OPERATION: u64 = 0x02;
    const OPEN_WRITE_BINARY: u64 = 5;

    /// A host file handle from `OPEN_OPERATION`, closed when dropped.
    pub(super) struct HostFile(u64);

    impl HostFile {
        /// Create `path` on the host for writing binary, truncating it. The copy is null
        /// (NUL)-terminated and the host is given the length without the NUL.
        pub(super) fn create(path: &str) -> Option<Self> {
            let bytes = path.as_bytes();
            if bytes.len() >= 513 {
                return None;
            }
            let mut storage = [0u8; 513];
            storage[..bytes.len()].copy_from_slice(bytes);
            storage[bytes.len()] = 0;
            let block = [
                storage.as_ptr() as u64,
                OPEN_WRITE_BINARY,
                bytes.len() as u64,
            ];
            let handle = call(OPEN_OPERATION, block.as_ptr() as u64);
            (handle as i64 != -1).then_some(Self(handle))
        }

        /// Write all of `bytes`, true only when the host reports zero bytes unwritten.
        pub(super) fn write(&mut self, bytes: &[u8]) -> bool {
            let block = [self.0, bytes.as_ptr() as u64, bytes.len() as u64];
            call(WRITE_OPERATION, block.as_ptr() as u64) == 0
        }
    }

    impl Drop for HostFile {
        fn drop(&mut self) {
            let block = [self.0];
            call(CLOSE_OPERATION, block.as_ptr() as u64);
        }
    }

    /// One semihosting call: operation in `x0` or `a0`, parameter block in `x1` or `a1`, result
    /// back in the same register as the operation.
    #[cfg(target_arch = "aarch64")]
    fn call(operation: u64, block: u64) -> u64 {
        let mut result = operation;
        // SAFETY: `hlt #0xf000` is the aarch64 semihosting trap; the runner enables EL0
        // semihosting only under coverage, and `block` names a live array the operation reads.
        unsafe {
            core::arch::asm!(
                "hlt #0xf000",
                inout("x0") result,
                in("x1") block,
            );
        }
        result
    }

    /// One semihosting call: operation in `a0`, parameter block in `a1`, result back in `a0`.
    #[cfg(target_arch = "riscv64")]
    fn call(operation: u64, block: u64) -> u64 {
        let mut result = operation;
        // SAFETY: the RISC-V semihosting sequence, answered by QEMU run with
        // `-semihosting-config` and `userspace=on` under coverage, and `block` names a live array
        // the operation reads. The sequence must stay uncompressed and within one 16-byte-aligned
        // block, which QEMU's `trans_ebreak` requires to recognize it.
        unsafe {
            core::arch::asm!(
                ".option push",
                ".option norvc",
                ".balign 16",
                "slli zero, zero, 0x1f",
                "ebreak",
                "srai zero, zero, 7",
                ".option pop",
                inout("a0") result,
                in("a1") block,
            );
        }
        result
    }
}

#[cfg(all(feature = "coverage", target_arch = "x86_64"))]
mod channel {
    //! The x86_64 debug console stream: records framed as a name header and length-prefixed chunks.

    /// Write `bytes` to the coverage port, one byte at a time.
    fn write_to_port(bytes: &[u8]) {
        for &byte in bytes {
            // SAFETY: the kernel grants the dump thread port 0xe9 only under `coverage`, and this
            // write is a byte of the framed profile stream to the runner's `isa-debugcon`.
            unsafe {
                core::arch::asm!(
                    "out dx, al",
                    in("dx") coverage_wire::X86_64_COVERAGE_PORT,
                    in("al") byte,
                    options(nostack, preserves_flags),
                );
            }
        }
    }

    /// A record of the host profile stream, closed by writing the zero-length terminator.
    pub(super) struct HostFile(());

    impl HostFile {
        /// Start a record named by the part of `path` after its last `/`.
        pub(super) fn create(path: &str) -> Option<Self> {
            let name = path.rsplit('/').next().unwrap_or(path);
            let mut buffer = [0u8; 132];
            let header = coverage_wire::encode_record_header(name, &mut buffer)?;
            write_to_port(header);
            Some(Self(()))
        }

        /// Write all of `bytes` as one chunk; true for an empty slice or when framed and written.
        pub(super) fn write(&mut self, bytes: &[u8]) -> bool {
            if bytes.is_empty() {
                return true;
            }
            let Some(header) = coverage_wire::chunk_header(bytes.len()) else {
                return false;
            };
            write_to_port(&header);
            write_to_port(bytes);
            true
        }
    }

    impl Drop for HostFile {
        fn drop(&mut self) {
            write_to_port(&0u32.to_le_bytes());
        }
    }
}
