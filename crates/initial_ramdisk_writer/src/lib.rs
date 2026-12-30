//! **Packing the initial ramdisk**: the programs and the entries every archive carries, as one
//! `nifefs` image.
//!
//! [`compose`] takes the programs' bytes, the names the image is declared to carry, the image's
//! package catalog and its index sources, and returns the image. It refuses an archive missing a
//! declared program or one of the `std` programs every image ships, a program whose ELF
//! segments fall outside the address-space map's image band, and an image larger than the
//! address-space map's initial ramdisk window
//! ([`moho_abi::layout::INITIAL_RAMDISK_MAXIMUM_BYTES`]), which a kernel refuses. It appends the
//! measurement table last, so the table measures everything above it. The result is a pure
//! function of its inputs, so the host composer and a device updater that call it with the same
//! inputs write the same bytes. Reading a file in, writing the image out and the kernel's
//! measurement manifest stay with the caller. See `nifeos/record:notes/adding-a-program/the-archives.md`.

//! # BUGS
//!
//! - **The program list is the caller's.** This crate packs what it is given; which programs an
//!   image holds (the `[[bin]]` reader, the `packaged_only` list) is `xtask/src/archive.rs`, which a
//!   device does not have. The device updater composes from the packages it fetched.
//! - **The ELF check reads `PT_LOAD` headers by hand**, because `static_elf` refuses a foreign
//!   `e_machine` and the host packs riscv64 and x86_64 archives alongside aarch64 ones.
//!
//! Name: provisional. The crate is named for what it writes, with the tree's spelled-out word for
//! the thing (the initial ramdisk, `memory::initialize`'s and the loaders' term). Considered
//! `archive_writer` (the milestone block's phrase, but `package_archive` already makes "archive"
//! mean a package) and `nifefs_composer` (names the format, which `nifefs` already owns, and not
//! the catalog, the table and the checks this adds). The public names are provisional too.

#![no_std]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use alloc::{format, vec};
use core::fmt;

/// The `std` programs no image ships without, though they are built outside `components/`. `jig`
/// is the package client (milestone 809 (the package client becomes a program)); an image without
/// it boots, and the shell answers `jig` with a spawn failure, so the archive is refused instead.
///
/// Name: provisional, minted 2026-10-18 (UTC) by lane/image-needs-jig; moved into this crate
/// 2026-11-01 (UTC) by lane/976-part-4b-the-archive-writer-becomes-a-crate.
pub const SHIPPED_STD_PROGRAMS: [&str; 2] = ["jig", "mdr"];

/// A packed image and how many entries it holds.
///
/// Name: provisional, minted 2026-11-01 (UTC) by lane/976-part-4b-the-archive-writer-becomes-a-crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// The `nifefs` image, ready to write to a file or a partition.
    pub bytes: Vec<u8>,
    /// How many files the image holds, the catalog, the sources and the measurement table included.
    pub entries: usize,
}

/// A program whose image does not fit the address-space map.
///
/// Name: provisional, minted 2026-11-01 (UTC) by lane/976-part-4b-the-archive-writer-becomes-a-crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Misfit {
    /// The archive entry's name.
    pub name: String,
    /// Where it falls outside the band.
    pub placement: moho_abi::layout::Error,
}

impl fmt::Display for Misfit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "`{}` does not fit the address-space map: {}",
            self.name, self.placement
        )
    }
}

/// Why [`compose`] refused to write an image.
///
/// Name: provisional, minted 2026-11-01 (UTC) by lane/976-part-4b-the-archive-writer-becomes-a-crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Programs the caller declared the image carries are not among the entries.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by maintainer/archive-declared-list.
    MissingListedPrograms {
        /// The architecture the archive is for, as the caller spelled it.
        arch: String,
        /// Every declared program that is absent, in the order the caller declared them.
        missing: Vec<String>,
    },
    /// A program in [`SHIPPED_STD_PROGRAMS`] is not among the entries.
    MissingShippedProgram {
        /// The architecture the archive is for, as the caller spelled it.
        arch: String,
        /// The program that is absent.
        program: &'static str,
    },
    /// At least one program's image falls outside the address-space map's image band.
    OutsideImageBand(Vec<Misfit>),
    /// The image is larger than [`moho_abi::layout::INITIAL_RAMDISK_MAXIMUM_BYTES`], the most the
    /// address-space map's initial ramdisk window holds. A kernel halts on such an archive rather
    /// than map it over the next window, so it is refused here, where the build can still drop a
    /// program.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/initial-ramdisk-bound.
    ArchiveLargerThanItsWindow {
        /// The architecture the archive is for, as the caller spelled it.
        arch: String,
        /// The image's size in bytes. When the refusal comes before the measurement table is
        /// packed, the size of everything else, which the table can only add to.
        size_bytes: u64,
        /// [`moho_abi::layout::INITIAL_RAMDISK_MAXIMUM_BYTES`].
        maximum_bytes: u64,
    },
    /// `nifefs` refused the entries: too many files or a bad name.
    Pack {
        /// What `nifefs::write_image` returned.
        error: nifefs::Error,
        /// How many entries were being packed.
        files: usize,
        /// The image size `nifefs::image_size` asked for.
        size: usize,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::MissingListedPrograms { arch, missing } => {
                write!(f, "the {arch} archive has no ")?;
                for (i, program) in missing.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "`{program}`")?;
                }
                f.write_str(", which it is declared to carry")
            }
            Error::MissingShippedProgram { arch, program } => {
                write!(
                    f,
                    "the {arch} archive has no `{program}`, which every image ships"
                )
            }
            Error::OutsideImageBand(misfits) => {
                for (i, misfit) in misfits.iter().enumerate() {
                    if i > 0 {
                        f.write_str("\n")?;
                    }
                    write!(f, "{misfit}")?;
                }
                Ok(())
            }
            Error::ArchiveLargerThanItsWindow {
                arch,
                size_bytes,
                maximum_bytes,
            } => write!(
                f,
                "the {arch} archive is {size_bytes} bytes, larger than the {maximum_bytes} bytes the \
                 address-space map's initial ramdisk window holds"
            ),
            Error::Pack { error, files, size } => {
                write!(f, "{error:?} ({files} files, {size} bytes)")
            }
        }
    }
}

/// **Pack `blobs`, the catalog, the index sources and the measurement table into one image.**
///
/// The entries are `blobs` in the order given, then the catalog under
/// [`package_archive::CATALOG`], then the sources under [`package_index::SOURCES_ENTRY`], then the
/// table under [`measured_boot::PROGRAM_MEASUREMENTS`]. The progenitor reads that last entry out of
/// the archive it already holds and refuses to load a program whose bytes it does not match; the
/// kernel's trust root vouches for the entry. `arch` only names the architecture in a refusal.
///
/// Refuses, before packing, an archive missing a program `listed` names (every one is named), an
/// archive missing a [`SHIPPED_STD_PROGRAMS`] entry, and one holding a program that does not fit
/// the image band (milestone 206 (a program image has under 896 KiB)); the band check names every
/// program that fails. `listed` is what the image is declared to carry, read by the caller from
/// somewhere other than `blobs`, so a caller that dropped a program on the way is refused.
/// Refuses an image larger than [`moho_abi::layout::INITIAL_RAMDISK_MAXIMUM_BYTES`] too, once
/// before the measurement table is hashed, so an oversized archive costs no digest, and once with
/// the table in it.
///
/// Name: provisional, minted 2026-11-01 (UTC) by lane/976-part-4b-the-archive-writer-becomes-a-crate.
pub fn compose<N: AsRef<str>, L: AsRef<str>>(
    arch: &str,
    blobs: &[(N, Vec<u8>)],
    listed: &[L],
    catalog: &str,
    sources: &str,
) -> Result<Image, Error> {
    let mut files: Vec<(&str, &[u8])> = blobs
        .iter()
        .map(|(name, bytes)| (name.as_ref(), bytes.as_slice()))
        .collect();
    files.push((package_archive::CATALOG, catalog.as_bytes()));
    files.push((package_index::SOURCES_ENTRY, sources.as_bytes()));
    listed_programs_present(arch, listed, &files)?;
    shipped_std_programs_present(arch, &files)?;
    programs_fit_the_address_space_map(&files)?;
    fits_the_archive_window(arch, nifefs::image_size(&files))?;
    let table = measurement_table(&files);
    files.push((measured_boot::PROGRAM_MEASUREMENTS, table.as_bytes()));

    let size = nifefs::image_size(&files);
    fits_the_archive_window(arch, size)?;
    let mut bytes = vec![0u8; size];
    // Carry the error: it names which of `MAXIMUM_FILES`, `image_size` and `write_image`'s bounds
    // check refused.
    if let Err(error) = nifefs::write_image(&files, &mut bytes) {
        return Err(Error::Pack {
            error,
            files: files.len(),
            size,
        });
    }
    Ok(Image {
        bytes,
        entries: files.len(),
    })
}

/// **The table the progenitor measures its own loads against** (milestone 104), packed as an
/// entry under [`measured_boot::PROGRAM_MEASUREMENTS`]. `files` is the archive's entries; returns
/// the table's text.
///
/// One `name sha256:<hex>` line, in the kernel manifest's format and parser
/// (`measured_boot::manifest_entries`), for every entry but the table itself, which cannot hold its
/// own digest. Sorted, so reordering the file list does not rewrite the table and relink the
/// kernel. An archive entry and not compiled into the progenitor, because the progenitor is in the
/// archive it measures: the kernel's trust root names the table instead, which keeps the build one
/// pass.
///
/// Name: provisional, minted 2026-11-01 (UTC) by lane/976-part-4b-the-archive-writer-becomes-a-crate.
pub fn measurement_table(files: &[(&str, &[u8])]) -> String {
    let mut lines: Vec<String> = files
        .iter()
        .filter(|(name, _)| *name != measured_boot::PROGRAM_MEASUREMENTS)
        .map(|(name, bytes)| {
            let hex = measured_boot::digest_text(&measured_boot::sha256(bytes));
            let hex = core::str::from_utf8(&hex).expect("a digest's text is ascii");
            format!("{name} {hex}\n")
        })
        .collect();
    lines.sort();
    let mut text = String::from(
        "# generated by cargo xtask: every program in this archive, for the progenitor to measure what it \
         loads\n",
    );
    for line in lines {
        text.push_str(&line);
    }
    text
}

/// Refuse `files` if a program `listed` names is not among them, naming every one that is not.
fn listed_programs_present<L: AsRef<str>>(
    arch: &str,
    listed: &[L],
    files: &[(&str, &[u8])],
) -> Result<(), Error> {
    let missing: Vec<String> = listed
        .iter()
        .map(AsRef::as_ref)
        .filter(|p| !files.iter().any(|(name, _)| name == p))
        .map(String::from)
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(Error::MissingListedPrograms {
            arch: String::from(arch),
            missing,
        })
    }
}

/// Refuse `files` if one of [`SHIPPED_STD_PROGRAMS`] is not among them.
fn shipped_std_programs_present(arch: &str, files: &[(&str, &[u8])]) -> Result<(), Error> {
    match SHIPPED_STD_PROGRAMS
        .iter()
        .find(|p| !files.iter().any(|(name, _)| name == *p))
    {
        None => Ok(()),
        Some(program) => Err(Error::MissingShippedProgram {
            arch: String::from(arch),
            program,
        }),
    }
}

/// **Every program in an archive fits the address-space map's image band** (milestone 206
/// (a program image has under 896 KiB)),
/// checked at packing because the kernel's loader only judges the programs a boot loads. Entries
/// that are not ELF (the catalog, the measurement table) are skipped.
fn programs_fit_the_address_space_map(files: &[(&str, &[u8])]) -> Result<(), Error> {
    let mut misfits = Vec::new();
    for (name, bytes) in files {
        let Some((lo, hi)) = image_span(bytes) else {
            continue;
        };
        if let Err(placement) = moho_abi::layout::check_image(
            memory_address_kinds::VirtualCpuAddress::new(lo),
            memory_address_kinds::VirtualCpuAddress::new(hi),
        ) {
            misfits.push(Misfit {
                name: String::from(*name),
                placement,
            });
        }
    }
    if misfits.is_empty() {
        Ok(())
    } else {
        Err(Error::OutsideImageBand(misfits))
    }
}

/// Refuse an image of `size` bytes that is larger than the address-space map's initial ramdisk
/// window, [`moho_abi::layout::INITIAL_RAMDISK_MAXIMUM_BYTES`].
fn fits_the_archive_window(arch: &str, size: usize) -> Result<(), Error> {
    let maximum = moho_abi::layout::INITIAL_RAMDISK_MAXIMUM_BYTES;
    // A `usize` wider than 64 bits holding more than `u64::MAX` is larger than the window too.
    let size = u64::try_from(size).unwrap_or(u64::MAX);
    if size <= maximum {
        Ok(())
    } else {
        Err(Error::ArchiveLargerThanItsWindow {
            arch: String::from(arch),
            size_bytes: size,
            maximum_bytes: maximum,
        })
    }
}

/// The page-rounded span of a 64-bit little-endian ELF's `PT_LOAD` segments, or `None` if `bytes`
/// is not one or has no loadable segment.
fn image_span(bytes: &[u8]) -> Option<(u64, u64)> {
    const PAGE: u64 = moho_abi::layout::PAGE_BYTES;
    let u16_at = |o: usize| Some(u16::from_le_bytes(bytes.get(o..o + 2)?.try_into().ok()?));
    let u32_at = |o: usize| Some(u32::from_le_bytes(bytes.get(o..o + 4)?.try_into().ok()?));
    let u64_at = |o: usize| Some(u64::from_le_bytes(bytes.get(o..o + 8)?.try_into().ok()?));
    if bytes.get(0..6)? != [0x7f, b'E', b'L', b'F', 2, 1] {
        return None;
    }
    let phoff = usize::try_from(u64_at(32)?).ok()?;
    let phentsize = usize::from(u16_at(54)?);
    let phnum = usize::from(u16_at(56)?);
    let (mut lo, mut hi) = (u64::MAX, 0u64);
    for i in 0..phnum {
        let ph = phoff.checked_add(i.checked_mul(phentsize)?)?;
        if u32_at(ph)? != 1 {
            continue; // not PT_LOAD
        }
        let vaddr = u64_at(ph + 16)?;
        let end = vaddr.checked_add(u64_at(ph + 40)?)?;
        lo = lo.min(vaddr / PAGE * PAGE);
        hi = hi.max(end.div_ceil(PAGE) * PAGE);
    }
    (lo < hi).then_some((lo, hi))
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use super::*;

    /// A 64-bit little-endian ELF with one `PT_LOAD` segment of 0x1800 bytes at `vaddr`.
    fn elf_at(vaddr: u64) -> Vec<u8> {
        let mut v = vec![0u8; 64 + 56];
        v[0..6].copy_from_slice(&[0x7f, b'E', b'L', b'F', 2, 1]);
        v[32..40].copy_from_slice(&64u64.to_le_bytes());
        v[54..56].copy_from_slice(&56u16.to_le_bytes());
        v[56..58].copy_from_slice(&1u16.to_le_bytes());
        v[64..68].copy_from_slice(&1u32.to_le_bytes());
        v[64 + 16..64 + 24].copy_from_slice(&vaddr.to_le_bytes());
        v[64 + 40..64 + 48].copy_from_slice(&0x1800u64.to_le_bytes());
        v
    }

    /// A declared list that asks for nothing, for the tests about another refusal.
    const NONE_LISTED: &[&str] = &[];

    /// The fixture archive: a program in the band, the two `std` programs every image ships, and
    /// 5000 bytes from a fixed xorshift stream.
    fn fixture() -> Vec<(&'static str, Vec<u8>)> {
        let mut noise = Vec::new();
        let mut x = 0x2545_f491u32;
        for _ in 0..5000 {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            noise.push((x >> 24) as u8);
        }
        vec![
            (
                "progenitor",
                elf_at(moho_abi::layout::IMAGE_BASE_VIRTUAL_ADDRESS.get()),
            ),
            ("jig", b"jig".to_vec()),
            ("mdr", b"mdr".to_vec()),
            ("wc", noise),
        ]
    }

    /// **The bytes this crate writes are the bytes `xtask/src/archive.rs` wrote** before the packer
    /// moved here. The digest was taken from the old `write_archive_with` over this fixture on
    /// 2026-11-01 (UTC); the 15,872 bytes are the five fixture entries, the catalog, the sources and
    /// the measurement table. A change to the format, the entry order or the table moves it.
    #[test]
    fn the_fixture_archive_has_the_digest_the_old_packer_gave_it() {
        let image = compose("fixture", &fixture(), NONE_LISTED, "catalog\n", "sources\n").unwrap();
        assert_eq!(image.bytes.len(), 15_872);
        assert_eq!(image.entries, 7);
        let digest = measured_boot::digest_text(&measured_boot::sha256(&image.bytes));
        assert_eq!(
            core::str::from_utf8(&digest).unwrap(),
            "sha256:bafba156b0342c87bd10fc500cc696ec045f7ee8569dabef3abf0518fde75101"
        );
    }

    /// The image reads back through the reader the kernel uses, and its table names every entry
    /// but itself, sorted.
    #[test]
    fn the_image_reads_back_and_its_table_measures_every_other_entry() {
        let image = compose("fixture", &fixture(), NONE_LISTED, "catalog\n", "sources\n").unwrap();
        let fs = nifefs::Fs::parse(&image.bytes).unwrap();
        assert_eq!(fs.read("jig"), Some(&b"jig"[..]));
        assert_eq!(fs.read(package_archive::CATALOG), Some(&b"catalog\n"[..]));
        let table =
            core::str::from_utf8(fs.read(measured_boot::PROGRAM_MEASUREMENTS).unwrap()).unwrap();
        let names: Vec<&str> = table
            .lines()
            .filter(|l| !l.starts_with('#'))
            .map(|l| l.split(' ').next().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "jig",
                "mdr",
                "package_catalog",
                "package_index_sources",
                "progenitor",
                "wc"
            ]
        );
    }

    /// An archive missing a program it was declared to carry is refused, and the refusal names
    /// every one missing rather than the first, so one rebuild fixes them all.
    #[test]
    fn an_archive_missing_a_listed_program_is_refused_naming_each() {
        let blobs = fixture();
        let listed = ["progenitor", "ext4_server_program", "jig", "ext4_formatter"];
        let Err(Error::MissingListedPrograms { arch, missing }) =
            compose("x86_64", &blobs, &listed, "", "")
        else {
            panic!("an archive without ext4_server_program or ext4_formatter was packed");
        };
        assert_eq!(arch, "x86_64");
        assert_eq!(missing, ["ext4_server_program", "ext4_formatter"]);
        let e = Error::MissingListedPrograms { arch, missing };
        assert_eq!(
            e.to_string(),
            "the x86_64 archive has no `ext4_server_program`, `ext4_formatter`, which it is declared to carry"
        );
    }

    /// An archive without `jig`, or without `mdr`, is refused with the program's name rather than
    /// packed into an image whose shell answers the name with a spawn failure.
    #[test]
    fn an_archive_without_jig_or_mdr_is_refused_by_name() {
        let e = shipped_std_programs_present("x86_64", &[("progenitor", b"")]).unwrap_err();
        assert!(e.to_string().contains("no `jig`"), "{e}");
        let e = shipped_std_programs_present("x86_64", &[("jig", b"")]).unwrap_err();
        assert!(e.to_string().contains("no `mdr`"), "{e}");
        assert!(shipped_std_programs_present("x86_64", &[("jig", b""), ("mdr", b"")]).is_ok());
        let mut blobs = fixture();
        blobs.retain(|(name, _)| *name != "mdr");
        assert!(matches!(
            compose("x86_64", &blobs, NONE_LISTED, "", ""),
            Err(Error::MissingShippedProgram { program: "mdr", .. })
        ));
    }

    /// A program linked where the map says passes, and one linked at lld's default base is named.
    #[test]
    fn an_archive_program_outside_the_image_band_is_named() {
        let good = elf_at(moho_abi::layout::IMAGE_BASE_VIRTUAL_ADDRESS.get());
        let formatter_as_it_was = elf_at(0x20_0000);
        assert_eq!(
            image_span(&good),
            Some((
                moho_abi::layout::IMAGE_BASE_VIRTUAL_ADDRESS.get(),
                moho_abi::layout::IMAGE_BASE_VIRTUAL_ADDRESS.get() + 0x2000
            ))
        );
        assert!(
            programs_fit_the_address_space_map(&[("good", &good), ("catalog", b"text")]).is_ok()
        );
        let Err(Error::OutsideImageBand(misfits)) =
            programs_fit_the_address_space_map(&[("ext4_formatter", &formatter_as_it_was)])
        else {
            panic!("a program at 0x200000 fits the band");
        };
        assert_eq!(misfits.len(), 1);
        assert_eq!(misfits[0].name, "ext4_formatter");
    }

    /// A name `nifefs` cannot hold is carried out with the file count and size, which are what a
    /// reader hunts for otherwise.
    #[test]
    fn a_name_nifefs_refuses_comes_back_with_the_counts() {
        let mut blobs = fixture();
        blobs.push(("a\0b", Vec::new()));
        let Err(Error::Pack { error, files, .. }) = compose("x86_64", &blobs, NONE_LISTED, "", "")
        else {
            panic!("a name with a NUL was packed");
        };
        assert_eq!(error, nifefs::Error::NameHasNul);
        assert_eq!(files, 8);
    }

    /// Each refusal reads as one line per program, in file order, with nothing before the first
    /// and nothing after the last: the stderr text `xtask` prefixes line by line.
    #[test]
    fn a_refusal_reads_one_line_per_misfit() {
        let low = elf_at(0x20_0000);
        let Err(refusal) =
            programs_fit_the_address_space_map(&[("ext4_formatter", &low), ("other", &low)])
        else {
            panic!("programs at 0x200000 fit the band");
        };
        let placement = moho_abi::layout::check_image(
            memory_address_kinds::VirtualCpuAddress::new(0x20_0000),
            memory_address_kinds::VirtualCpuAddress::new(0x20_2000),
        )
        .unwrap_err();
        let line = |name: &str| format!("`{name}` does not fit the address-space map: {placement}");
        assert_eq!(
            refusal.to_string(),
            format!("{}\n{}", line("ext4_formatter"), line("other"))
        );
        let Error::OutsideImageBand(misfits) = &refusal else {
            panic!("not a band refusal");
        };
        assert_eq!(misfits[0].to_string(), line("ext4_formatter"));
        let one = Error::OutsideImageBand(misfits[..1].to_vec());
        assert_eq!(one.to_string(), line("ext4_formatter"));
    }

    /// An archive larger than the address-space map's initial ramdisk window is refused, and the
    /// refusal names its size and the bound. The big entry is zeroes, which the allocator hands
    /// over untouched, and the refusal comes before any digest, so the test stays quick.
    #[test]
    fn an_archive_larger_than_its_window_is_refused_with_its_size() {
        let maximum = moho_abi::layout::INITIAL_RAMDISK_MAXIMUM_BYTES;
        let mut blobs = fixture();
        blobs.push(("large", vec![0u8; usize::try_from(maximum).unwrap()]));
        let Err(refusal) = compose("riscv64", &blobs, NONE_LISTED, "", "") else {
            panic!("an archive over {maximum} bytes was packed");
        };
        let Error::ArchiveLargerThanItsWindow {
            arch,
            size_bytes: size,
            maximum_bytes: named,
        } = &refusal
        else {
            panic!("refused for another reason: {refusal}");
        };
        assert_eq!(arch, "riscv64");
        assert!(*size > maximum, "{size} is not over {maximum}");
        assert_eq!(*named, maximum);
        assert_eq!(
            refusal.to_string(),
            format!(
                "the riscv64 archive is {size} bytes, larger than the {maximum} bytes the \
                 address-space map's initial ramdisk window holds"
            )
        );
    }

    /// The bound itself is allowed and one byte more is not: the window holds exactly
    /// [`moho_abi::layout::INITIAL_RAMDISK_MAXIMUM_BYTES`].
    #[test]
    fn the_archive_window_holds_exactly_its_maximum() {
        let maximum = moho_abi::layout::INITIAL_RAMDISK_MAXIMUM_BYTES;
        let at = usize::try_from(maximum).unwrap();
        assert_eq!(fits_the_archive_window("x86_64", at), Ok(()));
        assert_eq!(
            fits_the_archive_window("x86_64", at + 1),
            Err(Error::ArchiveLargerThanItsWindow {
                arch: String::from("x86_64"),
                size_bytes: maximum + 1,
                maximum_bytes: maximum,
            })
        );
    }

    /// An ELF whose only `PT_LOAD` segment is empty has no span, so it is never judged against
    /// the band.
    #[test]
    fn an_empty_loadable_segment_has_no_span() {
        let mut empty = elf_at(0);
        empty[64 + 40..64 + 48].copy_from_slice(&0u64.to_le_bytes());
        assert_eq!(image_span(&empty), None);
    }
}
