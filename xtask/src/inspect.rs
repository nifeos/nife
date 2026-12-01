//! Looking at what was built: `gdb`, `objdump`, and the flat `image` with its header dumped.

use std::process::Command;

use crate::host::{kernel_elf, llvm_tool, run, workspace_root};
use crate::{RISCV64_TARGET, RUNNER, TARGET, X86_TARGET, build};

/// Boot the kernel with QEMU frozen and a GDB stub listening.
///
/// `-s` opens the stub on :1234, `-S` holds the CPU before the first instruction.
/// The kernel ELF carries symbols and full DWARF (`debug = 2` for this build), so GDB shows Rust
/// source lines, arguments and locals rather than raw addresses (nifeos/record:notes/elf.md). Point GDB at the **ELF**, even though QEMU
/// is running the flat image: the image has no symbols, and the addresses match.
///
/// This is the tool that will save you at milestone 4, when the MMU comes on and
/// `println!` stops being an option.
pub(crate) fn gdb() -> bool {
    // The dev profile carries line tables only (the root Cargo.toml says why), which leaves a
    // debugger without arguments and locals. This build asks cargo for full debuginfo instead, so
    // `info args` and `print` work. It is a different build from the gated one, so cargo rebuilds
    // the kernel when this command and another alternate.
    // SAFETY: `set_var` became unsafe in edition 2024 because it races other threads. xtask is
    // single-threaded here: this runs on the main thread before the child that reads it is spawned.
    unsafe { std::env::set_var("CARGO_PROFILE_DEV_DEBUG", "2") };
    if !build() {
        return false;
    }

    let elf = kernel_elf();
    eprintln!("QEMU is paused, waiting for a debugger on localhost:1234.");
    eprintln!("In another terminal:");
    eprintln!();
    eprintln!("    gdb {elf}");
    eprintln!("    (gdb) target remote :1234");
    eprintln!("    (gdb) break kernel_main");
    eprintln!("    (gdb) continue");
    eprintln!();
    eprintln!("To watch boot.s set up the stack and zero .bss:");
    eprintln!();
    eprintln!("    (gdb) break _boot");
    eprintln!("    (gdb) layout asm");
    eprintln!("    (gdb) si          # step one instruction");
    eprintln!();

    run(RUNNER, &[&elf, "-s", "-S"])
}

pub(crate) fn objdump() -> bool {
    if !build() {
        return false;
    }
    match llvm_tool("llvm-objdump") {
        Some(tool) => run(
            &tool,
            &[
                "-d",
                "--no-show-raw-insn",
                "-M",
                "no-aliases",
                &kernel_elf(),
            ],
        ),
        None => false,
    }
}

/// Build the flat arm64 Image and show its 64-byte header.
///
/// Useful when the header is wrong, which is a failure mode with no diagnostics at
/// all: QEMU simply falls back to treating the file as an anonymous blob, boots it,
/// and hands you a zero in x0. See nifeos/record:notes/boot-protocol.md.
pub(crate) fn image() -> bool {
    if !build() {
        return false;
    }
    let Some(objcopy) = llvm_tool("llvm-objcopy") else {
        return false;
    };

    let elf = kernel_elf();
    let img = format!("{elf}.img");
    // --remove-section: see the matching comment in helpers/qemu-runner-aarch64.sh. The ELF keeps
    // `.eh_frame`/`.eh_frame_hdr` (milestone: CFI in hand-written asm) for a debugger to read;
    // this flat Image, the thing a bootloader actually loads, does not need them along for the
    // ride.
    if !run(
        &objcopy,
        &[
            "-O",
            "binary",
            "--remove-section=.eh_frame",
            "--remove-section=.eh_frame_hdr",
            &elf,
            &img,
        ],
    ) {
        return false;
    }

    match std::fs::read(&img) {
        Ok(bytes) if bytes.len() >= 64 => {
            let magic = u32::from_le_bytes(bytes[56..60].try_into().unwrap());
            let text_offset = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
            let image_size = u64::from_le_bytes(bytes[16..24].try_into().unwrap());

            eprintln!("{img}  ({} bytes)", bytes.len());
            eprintln!();
            eprintln!("  text_offset  {text_offset:#x}");
            eprintln!("  image_size   {image_size:#x}");
            eprintln!(
                "  magic        {magic:#010x}  {}",
                if magic == 0x644d5241 {
                    "ok (\"ARM\\x64\")"
                } else {
                    "WRONG - QEMU will not treat this as a kernel"
                }
            );
            magic == 0x644d5241
        }
        Ok(_) => {
            eprintln!("image is shorter than its own 64-byte header");
            false
        }
        Err(e) => {
            eprintln!("cannot read {img}: {e}");
            false
        }
    }
}

/// The namespace `read_stripped` files a stripped copy under, from the triple in `path`.
///
/// Only a triple names an architecture or a std build; the checkout's own directory name is not
/// evidence of anything, so no arm may match on a bare `nife`.
fn strip_tag(path: &str) -> &'static str {
    if path.contains(RISCV64_TARGET) {
        "riscv64"
    } else if path.contains(X86_TARGET) {
        "x86"
    } else if path.contains(TARGET) {
        // Provisional name: the aarch64 bare-metal tag, so `host` means real host builds only.
        "aarch64"
    } else if path.contains("riscv64-unknown-nife") {
        "std-riscv64"
    } else if path.contains("x86_64-unknown-nife") {
        "std-x86"
    } else if path.contains("aarch64-unknown-nife") {
        "std"
    } else {
        "host"
    }
}

/// **Read the ELF at `path` for shipping, with its symbol table and debug information removed**
/// (`llvm-objcopy --strip-all`), and return the stripped bytes. Every packed program, every
/// installed one and every release kernel goes through here.
///
/// The initial ramdisk is reserved RAM, and nothing on the machine reads a symbol or a `.debug_*`
/// section: `static_elf` parses program headers only, and a fault prints raw addresses. They are
/// named offline against the unstripped ELF of the same commit, which a rebuild reproduces
/// (`script/build-is-reproducible`); nifeos/record:notes/progenitor-and-loading.md, "The archive
/// carries stripped ELFs", says how. A missing `llvm-objcopy` is a hard failure, because the
/// measured-boot digest (§26 (the fault endpoint)'s phase B.1) is taken over these bytes, and a
/// build whose bytes depended on installed tools would have a different trust root on each machine.
///
/// The strip must leave every `PT_NOTE` as it was: the manifest note and the `INTERFACES` note are
/// what spawn reads, and a program that lost them would be refused. `--strip-all` keeps them,
/// because a note segment is allocated content and not a section the tool drops, and
/// [`notes_survive`] refuses the bytes if a strip ever does otherwise.
pub(crate) fn read_stripped(path: &str) -> std::io::Result<Vec<u8>> {
    let objcopy = llvm_tool("llvm-objcopy").ok_or_else(|| {
        std::io::Error::other("llvm-objcopy not found; the llvm-tools rustup component provides it")
    })?;
    let out = workspace_root().join("target/stripped");
    std::fs::create_dir_all(&out)?;
    let stem = std::path::Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("program");
    // Namespaced by the triple the binary was built for, so two architectures' builds of a program
    // cannot overwrite each other's stripped copy and have the wrong one measured into a trust
    // root. Each arm of `strip_tag` is anchored on a full triple: an x86 Linux CI runner's host
    // paths contain `x86_64-unknown-linux-gnu`, and every checkout lives under a directory called
    // `nife`.
    let tag = strip_tag(path);
    let dst = out.join(format!("{tag}-{stem}"));
    // Fail before running the tool if the input is missing, so the caller's error message names the
    // binary it wanted rather than objcopy's exit status.
    std::fs::metadata(path)?;
    let status = Command::new(&objcopy)
        .arg("--strip-all")
        .arg(path)
        .arg(&dst)
        .status()?;
    if !status.success() {
        return Err(std::io::Error::other(format!(
            "{objcopy} --strip-all {path} failed ({status})"
        )));
    }
    let stripped = std::fs::read(&dst)?;
    notes_survive(&std::fs::read(path)?, &stripped)
        .map_err(|e| std::io::Error::other(format!("{path}: {e}")))?;
    Ok(stripped)
}

/// **Every `PT_NOTE` segment of `built` is in `stripped`, byte for byte and in order**, or why not.
///
/// Program headers only, the way spawn finds the notes (`static_elf::NoteSegments`), so a note the
/// strip moved out of its segment fails here as it would fail there. An input that is not an ELF64
/// file has no segments to keep, and then the output must not have any either.
fn notes_survive(built: &[u8], stripped: &[u8]) -> Result<(), String> {
    fn segments(elf: &[u8]) -> Result<Vec<&[u8]>, static_elf::NoteError> {
        let Ok(table) = static_elf::NoteSegments::from_head(elf) else {
            return Ok(Vec::new());
        };
        table.map(|s| Ok(&elf[s.range(elf.len())?])).collect()
    }
    let before = segments(built).map_err(|e| format!("its note segments do not read: {e}"))?;
    let after =
        segments(stripped).map_err(|e| format!("the strip broke its note segments: {e}"))?;
    if before != after {
        return Err(format!(
            "the strip changed its note segments ({} before, {} after, or their bytes differ), and \
             spawn reads the manifest and INTERFACES notes from them",
            before.len(),
            after.len()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod strip_tag_tests {
    use super::strip_tag;

    const CHECKOUT: &str = "/home/runner/work/nife/nife";

    #[test]
    fn std_program_is_tagged_std() {
        let p = format!("{CHECKOUT}/std_exerciser/target/aarch64-unknown-nife/release/x");
        assert_eq!(strip_tag(&p), "std");
    }

    #[test]
    fn bare_metal_program_gets_its_own_tag_despite_a_checkout_named_nife() {
        let p = format!("{CHECKOUT}/target/aarch64-unknown-none-softfloat/release/init");
        assert_eq!(strip_tag(&p), "aarch64");
    }

    #[test]
    fn host_build_is_tagged_host() {
        let p = format!("{CHECKOUT}/target/release/xtask");
        assert_eq!(strip_tag(&p), "host");
    }
}

#[cfg(test)]
mod notes_survive_tests {
    use super::notes_survive;

    /// An ELF64 header and one `PT_NOTE` holding `note`, or none when `phnum` is 0.
    fn elf(phnum: u16, note: &[u8]) -> Vec<u8> {
        let mut v = vec![0u8; 64 + 56];
        v[0..4].copy_from_slice(b"\x7fELF");
        v[4] = 2;
        v[5] = 1;
        v[32..40].copy_from_slice(&64u64.to_le_bytes());
        v[54..56].copy_from_slice(&56u16.to_le_bytes());
        v[56..58].copy_from_slice(&phnum.to_le_bytes());
        v[64..68].copy_from_slice(&4u32.to_le_bytes());
        v[72..80].copy_from_slice(&120u64.to_le_bytes());
        v[96..104].copy_from_slice(&(note.len() as u64).to_le_bytes());
        v[112..120].copy_from_slice(&4u64.to_le_bytes());
        v.extend_from_slice(note);
        v
    }

    /// The check is the only thing between a strip that drops the notes and an image whose every
    /// program spawn refuses, and no build exercises its refusal, so this does.
    #[test]
    fn a_strip_that_drops_or_changes_a_note_is_refused() {
        let note = [7u8; 24];
        let built = elf(1, &note);
        assert_eq!(notes_survive(&built, &built), Ok(()));
        assert!(notes_survive(&built, &elf(0, &note)).is_err());
        assert!(notes_survive(&built, &elf(1, &[8u8; 24])).is_err());
    }
}
