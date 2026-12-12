//! **A spawned program must fit the region it is spawned into** (`cargo xtask region-check`,
//! `script/region-check`).
//!
//! Name: provisional, minted 2026-11-14 (UTC) by lane program-region-size-check.
//!
//! The shell splits a fixed region off its budget for every native job
//! (`program_table::job_region_pages`: `JOB_REGION_PAGES`, or `DIRECTORY_JOB_REGION_PAGES` behind a
//! directory grant), and the progenitor builds the program, its stack, its tables and its records
//! out of that one carve. A program whose image grows past the carve fails at the first spawn with
//! "could not spawn", which the prompt cannot tell from an empty pool, and only a QEMU suite
//! notices. This reads each program's built ELF and says so on the host, naming the program, its
//! pages and the region.
//!
//! **What it measures.** The pages the image occupies once loaded (every `PT_LOAD` segment's
//! `p_memsz`, so `.bss` counts, merged where segments share a page), as the loader maps them, plus
//! the fixed costs in [`fixed_pages`], against the region. The region numbers are
//! `grant_plan`'s; the stack numbers are read out of `crates/system_initializer/src/layout.rs`, so
//! no number is copied here. The one number that is this file's own is [`TABLES_AND_RECORDS`], the
//! tables, thread control block, address-space root and mapping records of one address space, and
//! the margin [`MARGIN_PAGES`]; `nifeos/record:notes/system-initializer/budgets.md` says how each was chosen.
//!
//! Debug images by default, because a debug image is the largest and is what the suites spawn. A
//! `std` program is built elsewhere and with its own region, so it is skipped.
//!
//! **`--composed` measures a composed image instead** (milestone 909 (basalt composes the bootable
//! image from its packages)): the programs in the archive `cargo xtask base-image <arch>` wrote
//! under [`crate::base_image::composed_directory`], which came out of packages rather than this
//! tree's `target/`. It builds nothing. Every program the table names must be in that archive, as
//! every one must be built for the tree's check, so an image that lacks one is refused, naming it,
//! rather than passed for a program it never saw. Only an image composed with `--test` carries
//! every program the table names; one composed without it is refused on its first missing test
//! program.
//!
//! What a composed image is held to is still this tree's: the regions come from this tree's
//! `program_table` and the stacks from its `layout.rs`, as in the tree's mode. So `--composed`
//! answers whether the programs the image carries fit the regions this tree hands out, which is
//! the question when the image was composed from packages this tree built; for packages built at
//! another commit it measures their programs against this tree's limits, not their own. A member
//! the table does not name is not a program the table spawns into a job region, and is not read.

use std::collections::BTreeMap;

use moho_abi::grant::{DirectoryGrantDeclaration, StartupContract};
use object::Endianness;
use object::read::elf::{ElfFile64, ProgramHeader};
use program_table::{Program, isolated_child_region_pages, job_region_pages};

use crate::arguments::{Arch, Flag, Words};
use crate::host::workspace_root;
use crate::{RISCV64_TARGET, TARGET, X86_TARGET, profile_dir};

/// Pages one address space costs beyond its image and stack: the thread control block, the
/// address-space root, the intermediate tables for the windows a child touches (two
/// gigabyte-level tables, and on `x86_64` three more for the timebase page) and the mapping
/// records of §13 (capability revocation and untyped reclamation). Provisional: `top` (31 image pages) passes at 60 and cannot be built at 48, so
/// the true figure lies between 18 and 29 less its twelve stack pages.
const TABLES_AND_RECORDS: u64 = 8;

/// Pages that must stay free under the region after every cost above, so a program that is close
/// to the wall fails here rather than on the next small change. Provisional.
const MARGIN_PAGES: u64 = 4;

/// The program a directory grant puts beside the program (`fs_subtree_caretaker`); the
/// `fs_nameset_caretaker` that replaces it for a rename is no larger.
const CARETAKER: &str = "fs_subtree_caretaker";

/// **The stacks the layout adds to each image**, in pages, read from `layout.rs`: a job's, the
/// caretaker's beside a directory grant, and the isolated child shell's.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Stacks {
    pub(crate) child: u64,
    pub(crate) caretaker: u64,
    pub(crate) shell: u64,
}

/// One program's row: what it needs, what it has.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Row {
    pub(crate) program: String,
    pub(crate) image_pages: u64,
    pub(crate) need_pages: u64,
    pub(crate) region_pages: u64,
}

impl Row {
    /// The sentence a failure prints: the program, its size and the region it must fit.
    pub(crate) fn failure(&self) -> Option<String> {
        (self.need_pages + MARGIN_PAGES > self.region_pages).then(|| {
            format!(
                "{}: image {} pages, {} with its stack and tables, in a region of {} pages \
                 (margin {}): over by {}",
                self.program,
                self.image_pages,
                self.need_pages,
                self.region_pages,
                MARGIN_PAGES,
                (self.need_pages + MARGIN_PAGES).saturating_sub(self.region_pages)
            )
        })
    }
}

/// Pages a loaded image spans: the union of every `PT_LOAD` segment's `[vaddr, vaddr + memsz)`
/// rounded out to pages.
pub(crate) fn loaded_pages(elf: &[u8]) -> Result<u64, String> {
    let file = ElfFile64::<Endianness>::parse(elf).map_err(|e| format!("not an ELF64: {e}"))?;
    let endian = file.endian();
    let mut pages = std::collections::BTreeSet::new();
    for header in file.elf_program_headers() {
        if header.p_type(endian) != object::elf::PT_LOAD {
            continue;
        }
        let start = header.p_vaddr(endian);
        let end = start + header.p_memsz(endian);
        if end == start {
            continue;
        }
        for page in start / 4096..end.div_ceil(4096) {
            pages.insert(page);
        }
    }
    Ok(pages.len() as u64)
}

/// The constant `name` from `layout.rs`'s `pub const NAME: u64 = N;`.
fn layout_constant(layout: &str, name: &str) -> Result<u64, String> {
    let needle = format!("const {name}: u64 = ");
    layout
        .lines()
        .find_map(|l| l.split_once(&needle).map(|(_, rest)| rest))
        .and_then(|rest| rest.trim_end_matches(';').trim().parse().ok())
        .ok_or_else(|| format!("layout.rs has no `{needle}<number>;` line"))
}

/// Pages one address space costs besides its image: the stack and [`TABLES_AND_RECORDS`].
fn fixed_pages(stack_pages: u64) -> u64 {
    stack_pages + TABLES_AND_RECORDS
}

/// Rows for every native program in `program_table::Program::ALL`, given each built program's loaded
/// pages by archive name. A program with no entry in `sizes` is reported as an error: the check
/// would otherwise pass for a program it never saw.
///
/// [`Program::Swish`] is the isolated child `swish -c` starts (milestone 52 (subshells without
/// `fork`)), not a job: the spawn service builds it in a region of its own,
/// [`isolated_child_region_pages`], with the shell's taller stack and a directory's caretaker, and
/// it is held to that region rather than to a job's.
pub(crate) fn rows(sizes: &BTreeMap<String, u64>, stacks: Stacks) -> Result<Vec<Row>, String> {
    let size = |name: &str| {
        sizes
            .get(name)
            .copied()
            .ok_or_else(|| format!("no image of `{name}` to measure"))
    };
    let mut out = Vec::new();
    for program in Program::ALL {
        let manifest = program.manifest();
        if matches!(manifest.startup, StartupContract::Std) {
            continue;
        }
        let child = matches!(program, Program::Swish);
        let directory =
            child || !matches!(manifest.directory, DirectoryGrantDeclaration::Forbidden);
        let image = size(program.name())?;
        let stack = if child { stacks.shell } else { stacks.child };
        let mut need = image + fixed_pages(stack);
        if directory {
            // The caretaker is a second address space in the same carve, with its own stack (one
            // page `build_child` maps, and `CARETAKER_STACK_PAGES` more) and tables.
            need += size(CARETAKER)? + fixed_pages(stacks.caretaker + 1);
        }
        let region = if child {
            isolated_child_region_pages(image, stacks.shell - stacks.child)
        } else {
            job_region_pages(&manifest, directory)
        };
        out.push(Row {
            program: program.name().to_string(),
            image_pages: image,
            need_pages: need,
            region_pages: region,
        });
    }
    Ok(out)
}

/// **Where the measured programs come from**: this tree's build, or a composed image's archive.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane/909-region-check-on-composed-image.
enum Source {
    /// `target/<triple>/<profile>/<name>`, built first unless `--no-build`.
    Tree { build: bool },
    /// The archive `base-image` wrote for the architecture.
    Composed,
}

/// **The words `region-check` reads**: the architecture and where the programs come from. A
/// composed image is built by `base-image`, not here, so `--composed` with `--no-build` says
/// nothing more and is refused as a contradiction nobody meant.
fn read_words(words: &Words) -> Result<(Arch, Source), String> {
    let arch = words
        .arch()
        .map_err(|why| format!("region-check: --arch {why}"))?
        .unwrap_or(Arch::Aarch64);
    let source = match (words.has("--composed"), words.has("--no-build")) {
        (false, no_build) => Source::Tree { build: !no_build },
        (true, false) => Source::Composed,
        (true, true) => {
            return Err(
                "region-check: --composed builds nothing already; drop --no-build".to_string(),
            );
        }
    };
    Ok((arch, source))
}

/// **Each program's loaded pages, read from a composed archive.** A name the archive does not carry
/// is left out, and [`rows`] then refuses the check naming it. A member that is not an ELF64 is an
/// error, naming it.
fn archive_sizes(archive: &[u8], names: &[&str]) -> Result<BTreeMap<String, u64>, String> {
    let fs =
        nifefs::Fs::parse(archive).map_err(|e| format!("the archive does not parse: {e:?}"))?;
    let mut sizes = BTreeMap::new();
    for name in names {
        if let Some(bytes) = fs.read(name) {
            sizes.insert(
                name.to_string(),
                loaded_pages(bytes).map_err(|why| format!("{name} in the archive: {why}"))?,
            );
        }
    }
    Ok(sizes)
}

/// The stack sizes the job layout adds to each image, read from the system initializer's source so
/// the check and the layout cannot disagree.
fn stack_constants() -> Result<Stacks, String> {
    let layout_path = workspace_root().join("crates/system_initializer/src/layout.rs");
    let text = std::fs::read_to_string(&layout_path)
        .map_err(|e| format!("cannot read {}: {e}", layout_path.display()))?;
    Ok(Stacks {
        child: layout_constant(&text, "CHILD_STACK_PAGES")?,
        caretaker: layout_constant(&text, "CARETAKER_STACK_PAGES")?,
        shell: layout_constant(&text, "SHELL_STACK_PAGES")?,
    })
}

/// **The loaded pages of each program in `names`**, from this tree's build or from the composed
/// archive, and a phrase naming which.
fn measure(
    source: Source,
    arch: &str,
    target: &str,
    names: &[&str],
) -> Result<(BTreeMap<String, u64>, String), String> {
    match source {
        Source::Tree { .. } => {
            let mut sizes = BTreeMap::new();
            for name in names {
                let path =
                    workspace_root().join(format!("target/{target}/{}/{name}", profile_dir()));
                let measured = std::fs::read(&path)
                    .map_err(|e| format!("cannot read {}: {e}", path.display()))
                    .and_then(|bytes| loaded_pages(&bytes));
                // A `std` program is built elsewhere and has no image here; `rows` skips it, and
                // reports any native program that is missing.
                if let Ok(pages) = measured {
                    sizes.insert((*name).to_string(), pages);
                }
            }
            Ok((sizes, "this tree's build".to_string()))
        }
        Source::Composed => {
            let path = crate::base_image::composed_directory(arch).join("initrd.img");
            let archive = std::fs::read(&path).map_err(|e| {
                format!(
                    "--composed, and {} cannot be read ({e}); `cargo xtask base-image {arch}` \
                     writes it",
                    path.display()
                )
            })?;
            let sizes = archive_sizes(&archive, names)?;
            Ok((sizes, format!("the composed archive {}", path.display())))
        }
    }
}

/// `cargo xtask region-check [--arch aarch64|riscv64|x86_64] [--no-build | --composed]`.
pub(crate) fn region_check() -> bool {
    let flags = [
        Flag::Value("--arch"),
        Flag::Switch("--no-build"),
        Flag::Switch("--composed"),
    ];
    let (arch, source) =
        match Words::of_this_run("region-check", &flags).and_then(|words| read_words(&words)) {
            Ok(read) => read,
            Err(why) => {
                eprintln!("{why}");
                return false;
            }
        };
    let target = match arch {
        Arch::Aarch64 => TARGET,
        Arch::Riscv64 => RISCV64_TARGET,
        Arch::X86_64 => X86_TARGET,
    };
    let arch = arch.name();
    if matches!(source, Source::Tree { build: true }) && !crate::archive::build_programs(target) {
        eprintln!("region-check: building the programs failed");
        return false;
    }
    let stacks = match stack_constants() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("region-check: {e}");
            return false;
        }
    };
    let mut names: Vec<&str> = Program::ALL.iter().map(|p| p.name()).collect();
    names.push(CARETAKER);
    let (sizes, measured_from) = match measure(source, arch, target, &names) {
        Ok(measured) => measured,
        Err(why) => {
            eprintln!("region-check: {why}");
            return false;
        }
    };
    let table = match rows(&sizes, stacks) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("region-check: {e} in {measured_from}");
            return false;
        }
    };
    let mut failed = false;
    for row in &table {
        println!(
            "region-check: {arch} {:<28} image {:>4} need {:>4} region {:>4}",
            row.program, row.image_pages, row.need_pages, row.region_pages
        );
        if let Some(why) = row.failure() {
            eprintln!("region-check: FAIL {arch} {why}");
            failed = true;
        }
    }
    if failed {
        eprintln!(
            "region-check: a program outgrew its job region; shrink it, or raise the region in \
             grant_plan with a measured reason (nifeos/record:notes/system-initializer/budgets.md)"
        );
    } else {
        println!(
            "region-check: PASS ({arch}, {} programs from {measured_from}, margin {MARGIN_PAGES} \
             pages)",
            table.len()
        );
    }
    !failed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(need: u64, region: u64) -> Row {
        Row {
            program: "date".into(),
            image_pages: need,
            need_pages: need,
            region_pages: region,
        }
    }

    #[test]
    fn a_program_under_the_region_less_the_margin_passes() {
        assert_eq!(row(60 - MARGIN_PAGES, 60).failure(), None);
    }

    #[test]
    fn a_program_inside_the_margin_fails_naming_program_pages_and_region() {
        let why = row(60 - MARGIN_PAGES + 1, 60).failure().expect("fails");
        assert!(why.starts_with("date: image 57 pages"), "{why}");
        assert!(why.contains("region of 60 pages"), "{why}");
        assert!(why.ends_with("over by 1"), "{why}");
    }

    #[test]
    fn the_layout_constants_are_read_from_the_source() {
        let text = "/// doc\npub const CHILD_STACK_PAGES: u64 = 12;\n";
        assert_eq!(layout_constant(text, "CHILD_STACK_PAGES"), Ok(12));
        assert!(layout_constant(text, "CARETAKER_STACK_PAGES").is_err());
    }

    /// The stacks `layout.rs` holds today, for the tests that need some.
    const STACKS: Stacks = Stacks {
        child: 12,
        caretaker: 4,
        shell: 28,
    };

    /// **The isolated child is held to its own region**, sized from its image, and not to a job's:
    /// a shell many times a job region passes, and its row counts the caretaker it stands beside.
    #[test]
    fn the_isolated_child_is_held_to_its_own_region() {
        let mut sizes: BTreeMap<String, u64> = Program::ALL
            .iter()
            .map(|p| (p.name().to_string(), 2))
            .collect();
        sizes.insert(Program::Swish.name().to_string(), 225);
        sizes.insert(CARETAKER.to_string(), 8);
        let table = rows(&sizes, STACKS).expect("every image is measured");
        let shell = table
            .iter()
            .find(|r| r.program == Program::Swish.name())
            .expect("the shell has a row");
        assert_eq!(shell.region_pages, isolated_child_region_pages(225, 16));
        assert_eq!(
            shell.need_pages,
            225 + 28 + TABLES_AND_RECORDS + 8 + 5 + TABLES_AND_RECORDS
        );
        assert_eq!(shell.failure(), None);
    }

    #[test]
    fn a_missing_image_is_an_error_not_a_pass() {
        assert!(rows(&BTreeMap::new(), STACKS).is_err());
    }

    /// **A little-endian ELF64 with one `PT_LOAD` segment** of `memory_bytes` at `virtual_address`,
    /// so the pages it loads are known without a build, on any host.
    fn elf_with_one_load(virtual_address: u64, memory_bytes: u64) -> Vec<u8> {
        let mut v = vec![0u8; 64 + 56];
        v[0..4].copy_from_slice(&[0x7f, b'E', b'L', b'F']);
        v[4] = 2; // 64-bit
        v[5] = 1; // little-endian
        v[6] = 1; // version
        v[16..18].copy_from_slice(&2u16.to_le_bytes()); // executable
        v[18..20].copy_from_slice(&0xb7u16.to_le_bytes()); // aarch64
        v[20..24].copy_from_slice(&1u32.to_le_bytes());
        v[32..40].copy_from_slice(&64u64.to_le_bytes()); // program headers at 64
        v[52..54].copy_from_slice(&64u16.to_le_bytes());
        v[54..56].copy_from_slice(&56u16.to_le_bytes());
        v[56..58].copy_from_slice(&1u16.to_le_bytes());
        v[64..68].copy_from_slice(&1u32.to_le_bytes()); // PT_LOAD
        v[80..88].copy_from_slice(&virtual_address.to_le_bytes());
        v[88..96].copy_from_slice(&virtual_address.to_le_bytes());
        v[104..112].copy_from_slice(&memory_bytes.to_le_bytes());
        v[112..120].copy_from_slice(&4096u64.to_le_bytes());
        v
    }

    /// A composed archive is measured member by member, and a name it does not carry is left out
    /// for `rows` to refuse rather than counted as fitting.
    #[test]
    fn a_composed_archive_is_measured_from_its_members() {
        // Three pages: the segment starts 16 bytes before a page boundary and runs two pages on.
        let elf = elf_with_one_load(0x40_0ff0, 2 * 4096);
        assert_eq!(loaded_pages(&elf), Ok(3));
        let pages = 3;
        let entries: [(&str, &[u8]); 2] = [("date", &elf), ("notes", b"not an elf")];
        let mut image = vec![0u8; nifefs::image_size(&entries)];
        let used = nifefs::write_image(&entries, &mut image).expect("the archive is written");
        image.truncate(used);
        let sizes = archive_sizes(&image, &["date", "top"]).expect("date is measured");
        assert_eq!(sizes.get("date"), Some(&pages));
        assert_eq!(
            sizes.get("top"),
            None,
            "a program the archive lacks is not invented"
        );
        let why = archive_sizes(&image, &["notes"]).unwrap_err();
        assert!(
            why.starts_with("notes in the archive: not an ELF64"),
            "{why}"
        );
        assert!(archive_sizes(b"not an archive", &["date"]).is_err());
        let refusal = rows(&sizes, STACKS).unwrap_err();
        assert!(refusal.starts_with("no image of `"), "{refusal}");
    }

    /// `--composed` and `--no-build` together are refused; each alone reads as itself.
    #[test]
    fn composed_with_no_build_is_refused() {
        let flags = [
            Flag::Value("--arch"),
            Flag::Switch("--no-build"),
            Flag::Switch("--composed"),
        ];
        let read = |words: &[&str]| {
            Words::read("region-check", words.iter().map(|w| w.to_string()), &flags)
                .and_then(|words| read_words(&words))
        };
        assert!(matches!(
            read(&["--composed"]),
            Ok((Arch::Aarch64, Source::Composed))
        ));
        assert!(matches!(
            read(&["--no-build"]),
            Ok((_, Source::Tree { build: false }))
        ));
        assert!(matches!(read(&[]), Ok((_, Source::Tree { build: true }))));
        let why = read(&["--composed", "--no-build"]).err().expect("refused");
        assert!(why.contains("drop --no-build"), "{why}");
    }
}
