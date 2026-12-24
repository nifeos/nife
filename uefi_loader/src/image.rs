//! **Placing a validated ELF by its *physical* addresses**, which is the one thing a boot loader
//! needs and an ordinary program loader never does.
//!
//! The kernel is linked high with `AT()`, so `p_vaddr` and `p_paddr` are unrelated even within one
//! file (`.text` at `p_vaddr` `0xffffffff8010a000` and `p_paddr` `0x10a000`, `.ap_trampoline` at
//! `0x8000` and `0x166000`). The headers are read by `static_elf::Elf::parse`, with
//! `static_elf::Segment::physical_address` (milestone 196 (a physical address on `elf::Segment`)),
//! which validates as it reads: bounds, overlap, W^X, and the entry inside an executable segment.
//! So a kernel that regressed to an `RWX` segment fails to boot on real firmware with a printed
//! reason, a second mechanism behind `script/image-permissions`. See nifeos/record:notes/x86-uefi-boot/loader-design.md.

//! # BUGS
//!
//! - **Segments must not overlap the loader's own image**, and nothing here checks it: the firmware
//!   is asked for exactly the kernel's `p_paddr` span (`kernel/link-x86_64.ld`'s `PHYS_START`) with
//!   `AllocateAddress`, so a conflict is an allocation failure with the range and the descriptors
//!   in the way printed, not corruption. That check is the firmware's.
//! - **`Elf::parse`'s overlap check is over `p_vaddr`, not `p_paddr`**, so a linker script that
//!   made two segments' physical ranges collide would pass, and the later would overwrite the
//!   earlier. No linker script in this tree can produce that (one script, one contiguous physical
//!   layout).

use static_elf::{Elf, Segment};

/// **Where one `PT_LOAD` segment runs and where it ships**: the three numbers [`physical_span`] and
/// [`physical_entry`] read from a [`Segment`]. A `Segment` can only come from `Elf::parse`, so the
/// arithmetic here takes these instead, and its tests state segments without forging an ELF.
///
/// Name: provisional. Considered: taking `Segment` directly, which leaves the arithmetic testable
/// only through forged images.
#[derive(Debug, Clone, Copy)]
pub struct SegmentPlacement {
    /// `p_vaddr`, where the segment runs.
    pub virtual_address: u64,
    /// `p_paddr`, where the segment ships.
    pub physical_address: u64,
    /// `p_memsz`, the bytes it occupies in memory.
    pub memory_size_bytes: u64,
}

impl From<Segment<'_>> for SegmentPlacement {
    fn from(segment: Segment<'_>) -> Self {
        Self {
            virtual_address: segment.virtual_address(),
            physical_address: segment.physical_address(),
            memory_size_bytes: segment.memory_size_bytes(),
        }
    }
}

/// The `[first, last)` physical range every `PT_LOAD` falls in, page-aligned outwards.
///
/// The firmware is asked for it in one `AllocatePages(AllocateAddress)` call: the segments are
/// contiguous by construction (one linker script), and one call is one failure to report instead
/// of thirteen. **Over `p_paddr`, not `p_vaddr`**: a program loader maps at `p_vaddr` and a firmware
/// loader places at `p_paddr`, and on this image they are unrelated
/// (`static_elf::Segment::physical_address`). `None` when there is no `PT_LOAD`, which `Elf::parse` cannot produce; a return value rather than an
/// `unwrap`, because this function is public and must be panic-free on its own terms.
pub fn physical_span(
    segments: impl Iterator<Item = SegmentPlacement>,
    page_size: u64,
) -> Option<(u64, u64)> {
    let mut first = u64::MAX;
    let mut last = 0u64;
    let mut any = false;
    for segment in segments {
        any = true;
        first = first.min(segment.physical_address);
        last = last.max(
            segment
                .physical_address
                .saturating_add(segment.memory_size_bytes),
        );
    }
    if !any {
        return None;
    }
    Some((
        first & !(page_size - 1),
        last.div_ceil(page_size).saturating_mul(page_size),
    ))
}

/// **The physical address the firmware should jump to**: `e_entry` translated through the segment
/// that contains it.
///
/// On `x86_64` this is the identity, because `_start` lives in `.boot`, linked where it is loaded.
/// The aarch64 and riscv64 kernels are linked in the high half with `AT()` placing them low
/// (`kernel/link-aarch64.ld`, `kernel/link-riscv64.ld`), so `e_entry` is a virtual address nothing
/// maps yet and the jump goes to `_start`'s bytes, as QEMU's `-kernel` and U-Boot's `booti` do.
///
/// `None` when no segment contains the entry, which `Elf::parse` refuses before this runs
/// (`EntryNotExecutable`); a return value rather than a panic for [`physical_span`]'s reason.
pub fn physical_entry(entry: u64, segments: impl Iterator<Item = SegmentPlacement>) -> Option<u64> {
    segments
        .filter(|s| entry >= s.virtual_address && entry - s.virtual_address < s.memory_size_bytes)
        .map(|s| s.physical_address + (entry - s.virtual_address))
        .next()
}

/// A sentence for the firmware console, for every way [`Elf::parse`] can refuse the kernel this
/// binary was built around.
///
/// Worded for somebody standing at a machine that will not boot: every one means **the build is
/// wrong**, not that a hostile file arrived, since the only ELF this loader sees is the kernel
/// `build.rs` embedded in it. Every variant the crate has today gets its own sentence. The crate
/// marks `static_elf::Error` non-exhaustive, so the match needs a last arm, and a variant the crate
/// adds later reaches it with a general sentence until a pin bump names it here.
pub const fn refusal(error: static_elf::Error) -> &'static str {
    use static_elf::Error::*;
    match error {
        TooSmall => "the embedded kernel is smaller than an ELF header",
        BadMagic => "the embedded kernel is not an ELF file",
        Not64Bit => "the embedded kernel is not ELF64",
        NotLittleEndian => "the embedded kernel is not little-endian",
        BadVersion => "the embedded kernel's ELF version is not 1",
        WrongMachine { .. } => {
            "the embedded kernel is for a different architecture than this loader"
        }
        NeedsRelocation => "the embedded kernel is a PIE and nothing here relocates it",
        NotExecutable => "the embedded kernel is not an executable",
        NeedsInterpreter { .. } => "the embedded kernel names a program interpreter",
        NeedsDynamicLinking { .. } => "the embedded kernel carries dynamic linking information",
        ProgramHeaderEntryTooSmall { .. } => {
            "the embedded kernel's program header entries are smaller than ELF64's"
        }
        ProgramHeadersOffsetOverflow => {
            "the embedded kernel's program header table offset overflows"
        }
        ProgramHeadersOutOfBounds { .. } => {
            "the embedded kernel's program header table is out of bounds"
        }
        SegmentOutOfBounds { .. } => "an embedded kernel segment runs past the end of the file",
        SegmentOffsetOverflow { .. } => "an embedded kernel segment's file offset overflows",
        MemorySmallerThanFile { .. } => "an embedded kernel segment has more bytes than memory",
        MemorySizeZero { .. } => "an embedded kernel segment occupies no memory",
        WritableAndExecutable { .. } => {
            "the embedded kernel ships a writable-executable segment (see kernel/link-x86_64.ld)"
        }
        SegmentUnreachable { .. } => {
            "an embedded kernel segment is neither readable nor executable"
        }
        SegmentsOverlap { .. } => "two embedded kernel segments want the same page",
        EntryNotExecutable => "the embedded kernel's entry point is not in an executable segment",
        VirtualAddressOverflow { .. } => {
            "an embedded kernel segment's address arithmetic overflows"
        }
        PageRoundedEndOverflow { .. } => {
            "an embedded kernel segment's end overflows when rounded up to a page"
        }
        TooManyProgramHeaders { .. } => {
            "the embedded kernel has more program headers than we will read"
        }
        BadNoteSegmentAlignment { .. } | NoteOutOfBounds { .. } | DuplicateNote { .. } => {
            "the embedded kernel has a malformed note segment"
        }
        _ => UNNAMED_REFUSAL,
    }
}

/// What [`refusal`] says for a variant `static_elf` added after the pin this loader names.
const UNNAMED_REFUSAL: &str =
    "the embedded kernel is refused for a reason this loader does not yet name";

/// **Does this ELF still carry DWARF?** True if any section is named `.debug_*`, and also true when
/// the section table cannot be read, because "could not prove it stripped" must not read as
/// "stripped".
///
/// A debug image cannot be installed (calef's ruling of 2026-10-03 UTC on the install boot slots: a
/// slot holds a release image), so the stick of a debug build offers no install. A debug kernel is
/// about 7.5 MB of which 5.8 MB is DWARF, and a slot is a fixed 64 MiB (`BOOT_FILE_MAXIMUM`).
/// `static_elf` reads program headers only, so this reads the section headers itself (ELF64,
/// little-endian). `cargo xtask`'s release path strips with `--strip-all`, which removes every
/// `.debug_*` section and the symbol table and keeps the section headers this reads.
pub fn carries_debug_info(elf: &[u8]) -> bool {
    fn u16_at(b: &[u8], at: usize) -> Option<usize> {
        Some(u16::from_le_bytes(b.get(at..at.checked_add(2)?)?.try_into().ok()?) as usize)
    }
    fn u32_at(b: &[u8], at: usize) -> Option<usize> {
        Some(u32::from_le_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?) as usize)
    }
    fn u64_at(b: &[u8], at: usize) -> Option<usize> {
        usize::try_from(u64::from_le_bytes(
            b.get(at..at.checked_add(8)?)?.try_into().ok()?,
        ))
        .ok()
    }
    fn scan(elf: &[u8]) -> Option<bool> {
        let shoff = u64_at(elf, 0x28)?;
        let entsize = u16_at(elf, 0x3a)?;
        let count = u16_at(elf, 0x3c)?;
        let names = u16_at(elf, 0x3e)?;
        if count == 0 {
            return Some(false);
        }
        if entsize < 0x28 || names >= count {
            return None;
        }
        let header = |i: usize| shoff.checked_add(i.checked_mul(entsize)?);
        if elf.len() < header(count)? {
            return None;
        }
        let strtab_at = header(names)?;
        let strtab_off = u64_at(elf, strtab_at.checked_add(0x18)?)?;
        let strtab_len = u64_at(elf, strtab_at.checked_add(0x20)?)?;
        let strtab = elf.get(strtab_off..strtab_off.checked_add(strtab_len)?)?;
        for i in 0..count {
            let name = u32_at(elf, header(i)?)?;
            if strtab.get(name..)?.starts_with(b".debug_") {
                return Some(true);
            }
        }
        Some(false)
    }
    scan(elf).unwrap_or(true)
}

/// Parse and validate the embedded kernel, with this loader's wording on a refusal.
pub fn parse(bytes: &[u8]) -> Result<Elf<'_>, &'static str> {
    Elf::parse(bytes).map_err(refusal)
}

#[cfg(test)]
mod tests {
    use static_elf::{EXECUTABLE, NATIVE_MACHINE, READABLE, WRITABLE};

    use super::*;

    /// [`SegmentPlacement`]'s fields are all public, so the span can be tested against hand-built
    /// segments rather than against a forged ELF. The forging belongs to `static_elf`'s own tests, which is
    /// where `Elf::parse` is proved; what is under test here is the arithmetic over `p_paddr`.
    fn seg(paddr: u64, memsz: u64) -> SegmentPlacement {
        SegmentPlacement {
            virtual_address: paddr + 0xffff_ffff_8000_0000,
            physical_address: paddr,
            memory_size_bytes: memsz,
        }
    }

    #[test]
    fn a_high_half_entry_is_entered_where_its_bytes_are() {
        // aarch64's shape: `_start` at 0xffff_0000_4008_0000, loaded at 0x4008_0000.
        let text = SegmentPlacement {
            virtual_address: 0xffff_0000_4008_0000,
            physical_address: 0x4008_0000,
            memory_size_bytes: 0x2_0000,
        };
        assert_eq!(
            physical_entry(0xffff_0000_4008_0040, [text].into_iter()),
            Some(0x4008_0040)
        );
        // x86_64's shape: `.boot` is linked where it loads, so the translation is the identity.
        let boot = SegmentPlacement {
            virtual_address: 0x200_0000,
            physical_address: 0x200_0000,
            memory_size_bytes: 0x1000,
        };
        assert_eq!(
            physical_entry(0x200_0010, [boot].into_iter()),
            Some(0x200_0010)
        );
        assert_eq!(physical_entry(0x10, [boot, text].into_iter()), None);
    }

    /// **A segment contains its entry only below its end**: an entry exactly at one segment's end
    /// is the next segment's first byte, and translating it through the first would jump into the
    /// wrong physical page. Milestone 326 (turn a mutation score upward), 2026-09-24.
    #[test]
    fn an_entry_at_a_segments_end_belongs_to_the_next_segment() {
        let first = SegmentPlacement {
            virtual_address: 0xffff_0000_4008_0000,
            physical_address: 0x4008_0000,
            memory_size_bytes: 0x1000,
        };
        let second = SegmentPlacement {
            virtual_address: 0xffff_0000_4008_1000,
            physical_address: 0x5000_0000,
            memory_size_bytes: 0x1000,
        };
        assert_eq!(
            physical_entry(0xffff_0000_4008_1000, [first, second].into_iter()),
            Some(0x5000_0000)
        );
        assert_eq!(
            physical_entry(0xffff_0000_4008_1000, [first].into_iter()),
            None
        );
    }

    /// The property this module exists for: the span is over **`p_paddr`**, so an image whose
    /// virtual addresses are in the high half still reports a low physical span.
    #[test]
    fn the_span_is_physical_and_page_aligned_outwards() {
        let segments = [
            seg(0x10_0000, 0x14),
            seg(0x10_9000, 0x4c000),
            seg(0x23_8123, 0x100),
        ];
        assert_eq!(
            physical_span(segments.into_iter(), 4096),
            Some((0x10_0000, 0x239_000))
        );
    }

    /// A `NOLOAD` section arrives as a segment with no bytes and a real size, and it has to be
    /// counted in the span or the firmware hands its memory to something else.
    #[test]
    fn a_noload_segment_still_reserves_its_memory() {
        let segments = [seg(0x10_2000, 0x7000)];
        assert_eq!(
            physical_span(segments.into_iter(), 4096),
            Some((0x10_2000, 0x109_000))
        );
    }

    /// The trampoline's shape: its `p_vaddr` is *below* every other segment's while its `p_paddr`
    /// is in the middle of the image. A span taken over `p_vaddr` would start at 0x8000 and ask the
    /// firmware for a megabyte of real-mode memory it does not own.
    #[test]
    fn a_segment_that_ships_high_and_runs_low_is_spanned_where_it_ships() {
        let trampoline = SegmentPlacement {
            virtual_address: 0x8000,
            physical_address: 0x16_6000,
            memory_size_bytes: 0xe0,
        };
        assert_eq!(
            physical_span([seg(0x10_0000, 0x14), trampoline].into_iter(), 4096),
            Some((0x10_0000, 0x167_000))
        );
    }

    #[test]
    fn an_image_with_no_load_segments_has_no_span() {
        assert_eq!(physical_span([].into_iter(), 4096), None);
    }

    /// **The rounding is outwards at BOTH ends, and only the low end had ever been asked.** Every
    /// other test here starts its lowest segment on a page boundary, where `first & !(page_size-1)`
    /// is the identity and any mask at all gives the right answer; the mutation run found two
    /// survivors on that expression for exactly that reason (`page_size + 1` and `page_size / 1`
    /// both clear bits the aligned inputs never had set).
    ///
    /// A segment that starts mid-page is not hypothetical bookkeeping. The firmware is asked for
    /// this range with one `AllocatePages(AllocateAddress)`, which takes a **page** number, so a
    /// span that begins above the segment's first byte asks for memory that starts after the bytes
    /// about to be written into it.
    #[test]
    fn a_segment_starting_mid_page_pulls_the_span_down_to_its_page() {
        let segments = [seg(0x10_0800, 0x100)];
        assert_eq!(
            physical_span(segments.into_iter(), 4096),
            Some((0x10_0000, 0x10_1000))
        );
    }

    /// Every refusal this test can build has its own sentence, and none of them is empty, so
    /// nobody fills a new arm by pasting the same string. The crate marks the variants that carry
    /// fields non-exhaustive, so code outside it cannot build them; this covers the unit variants,
    /// and `a_refused_image_arrives_as_this_loaders_sentence` reaches one with fields by parsing.
    #[test]
    fn every_refusal_says_something_of_its_own() {
        use static_elf::Error::*;
        let all = [
            TooSmall,
            BadMagic,
            Not64Bit,
            NotLittleEndian,
            BadVersion,
            NeedsRelocation,
            NotExecutable,
            ProgramHeadersOffsetOverflow,
            EntryNotExecutable,
        ];
        let mut seen: Vec<&str> = all.iter().map(|e| refusal(*e)).collect();
        assert!(seen.iter().all(|s| !s.is_empty() && *s != UNNAMED_REFUSAL));
        seen.sort_unstable();
        let before = seen.len();
        seen.dedup();
        assert_eq!(seen.len(), before, "two refusals share a sentence");
    }

    /// **Every refusal that carries fields has a sentence of its own too.** Code outside the crate
    /// cannot build those variants, so each is reached the way a broken build would reach it: a
    /// forged image with one field spoiled, handed to [`parse`]. Not one may fall through to
    /// [`UNNAMED_REFUSAL`], which is what deleting its arm would do, and no two may share a sentence.
    /// The note refusals are reached through `static_elf::NoteSearch`, since the parse checks where
    /// a note segment lies and not what it holds.
    #[test]
    fn every_refusal_with_fields_says_something_of_its_own() {
        const P: usize = 64;
        let spoil = |edit: &dyn Fn(&mut Vec<u8>)| {
            let mut bytes = forge(READABLE | EXECUTABLE, 0x10_2000);
            edit(&mut bytes);
            match parse(&bytes) {
                Ok(_) => panic!("accepted an image that must be refused"),
                Err(why) => why,
            }
        };
        let put = |v: &mut Vec<u8>, at: usize, value: u64| {
            v[at..at + 8].copy_from_slice(&value.to_le_bytes());
        };
        let mut seen = vec![
            // WrongMachine: a machine number no build of this loader is for.
            spoil(&|v| v[18..20].copy_from_slice(&0xfffeu16.to_le_bytes())),
            // NeedsInterpreter and NeedsDynamicLinking: PT_INTERP and PT_DYNAMIC.
            spoil(&|v| v[P..P + 4].copy_from_slice(&3u32.to_le_bytes())),
            spoil(&|v| v[P..P + 4].copy_from_slice(&2u32.to_le_bytes())),
            // ProgramHeaderEntryTooSmall: e_phentsize one short of ELF64's 56.
            spoil(&|v| v[54..56].copy_from_slice(&55u16.to_le_bytes())),
            // ProgramHeadersOffsetOverflow: e_phoff plus the table wraps.
            spoil(&|v| put(v, 32, u64::MAX)),
            // ProgramHeadersOutOfBounds: the table starts past the end of the file.
            spoil(&|v| put(v, 32, 4096)),
            // TooManyProgramHeaders: more than the crate will read.
            spoil(&|v| v[56..58].copy_from_slice(&65u16.to_le_bytes())),
            // MemorySmallerThanFile, MemorySizeZero: p_memsz under p_filesz, then both zero.
            spoil(&|v| put(v, P + 40, 0x10)),
            spoil(&|v| {
                put(v, P + 32, 0);
                put(v, P + 40, 0);
            }),
            // SegmentOffsetOverflow, SegmentOutOfBounds: p_offset wraps, then runs past the end.
            spoil(&|v| put(v, P + 8, u64::MAX)),
            spoil(&|v| put(v, P + 8, 4096)),
            // VirtualAddressOverflow, PageRoundedEndOverflow: the end wraps, then only its page does.
            spoil(&|v| put(v, P + 16, u64::MAX - 0x10)),
            spoil(&|v| put(v, P + 16, 0xffff_ffff_ffff_f010)),
            // SegmentUnreachable: neither readable nor executable.
            spoil(&|v| v[P + 4..P + 8].copy_from_slice(&WRITABLE.to_le_bytes())),
            // EntryNotExecutable: the entry point lies in no segment.
            spoil(&|v| put(v, 24, 0)),
            // NotExecutable: a relocatable object rather than an executable.
            spoil(&|v| v[16..18].copy_from_slice(&1u16.to_le_bytes())),
            // BadVersion.
            spoil(&|v| v[6] = 2),
            // SegmentsOverlap: a second header for the same bytes at the same address.
            spoil(&|v| {
                let header: Vec<u8> = v[P..P + 56].to_vec();
                v.splice(P + 56..P + 56, header);
                v[56..58].copy_from_slice(&2u16.to_le_bytes());
                put(v, P + 8, 64 + 2 * 56);
                put(v, P + 56 + 8, 64 + 2 * 56);
            }),
        ];
        let notes = static_elf::NoteSearch::new(b"GNU", 1).segment(&[], 3);
        seen.push(match notes {
            Err(error) => refusal(error),
            Ok(_) => panic!("a note alignment of 3 was accepted"),
        });
        assert!(
            seen.iter().all(|s| *s != UNNAMED_REFUSAL),
            "a refusal fell through to the unnamed sentence: {seen:?}"
        );
        seen.sort_unstable();
        let before = seen.len();
        seen.dedup();
        assert_eq!(seen.len(), before, "two refusals share a sentence");
    }

    /// A real property of the pair, cheap to state and easy to get wrong: a W^X violation is
    /// refused, and the sentence a person reads names the file to go and edit.
    #[test]
    fn a_writable_executable_segment_is_named_by_the_file_that_causes_it() {
        let bytes = forge(READABLE | WRITABLE | EXECUTABLE, 0x10_2000);
        assert!(parse(&bytes).is_err_and(|sentence| sentence.contains("link-x86_64.ld")));
    }

    /// One `PT_LOAD` segment, forged by hand, with the flags and the physical address the caller
    /// asks for. Adapted from `static_elf`'s own doc example, which is where the format is
    /// explained; what differs here is that `p_paddr` and `p_vaddr` are **not** equal, because a
    /// physical address unrelated to the virtual one is the whole shape this module deals in.
    ///
    /// `NATIVE_MACHINE` rather than a literal 62: `static_elf::Elf::parse` checks the machine of the build
    /// it is compiled into, and this test runs on whatever the developer's laptop is. The x86-64
    /// wording in [`refusal`] is about the kernel this loader ships, not about this check.
    fn forge(flags: u32, paddr: u64) -> Vec<u8> {
        const EHDR: usize = 64;
        const PHDR: usize = 56;
        let vaddr = paddr + 0xffff_ffff_8000_0000;
        let mut v = vec![0u8; EHDR + PHDR + 0x20];
        v[0..4].copy_from_slice(&[0x7f, b'E', b'L', b'F']);
        v[4] = 2; // ELFCLASS64
        v[5] = 1; // ELFDATA2LSB
        v[6] = 1; // EV_CURRENT
        v[20..24].copy_from_slice(&1u32.to_le_bytes());
        v[16..18].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
        v[18..20].copy_from_slice(&NATIVE_MACHINE.to_le_bytes());
        v[24..32].copy_from_slice(&vaddr.to_le_bytes()); // e_entry
        v[32..40].copy_from_slice(&(EHDR as u64).to_le_bytes()); // e_phoff
        v[54..56].copy_from_slice(&(PHDR as u16).to_le_bytes()); // e_phentsize
        v[56..58].copy_from_slice(&1u16.to_le_bytes()); // e_phnum

        let p = EHDR;
        v[p..p + 4].copy_from_slice(&1u32.to_le_bytes()); // PT_LOAD
        v[p + 4..p + 8].copy_from_slice(&flags.to_le_bytes());
        v[p + 8..p + 16].copy_from_slice(&((EHDR + PHDR) as u64).to_le_bytes()); // p_offset
        v[p + 16..p + 24].copy_from_slice(&vaddr.to_le_bytes());
        v[p + 24..p + 32].copy_from_slice(&paddr.to_le_bytes());
        v[p + 32..p + 40].copy_from_slice(&0x20u64.to_le_bytes()); // p_filesz
        v[p + 40..p + 48].copy_from_slice(&0x20u64.to_le_bytes()); // p_memsz
        v
    }

    /// **Nothing called [`parse`] until this test, which is the hole the mutation run could not
    /// even report.** Its one mutant (`Ok(Default::default())`) is unviable because `static_elf::Elf` has
    /// no `Default`, so the tool scored the function as if it did not exist; see the note in
    /// nifeos/record:notes/mutation-testing.md for why deriving one here would be the wrong repair.
    ///
    /// What this asserts is the thing an unviable mutant hides: an accepted image comes back
    /// *carrying its contents*, so a wrapper that returned an empty `Elf` would fail here rather
    /// than boot a machine into a kernel with no segments.
    #[test]
    fn an_accepted_image_arrives_with_its_segments_and_its_entry() {
        let bytes = forge(READABLE | EXECUTABLE, 0x10_2000);
        let elf = match parse(&bytes) {
            Ok(elf) => elf,
            Err(why) => panic!("a well-formed executable was refused: {why}"),
        };
        assert_eq!(elf.entry(), 0x10_2000 + 0xffff_ffff_8000_0000);
        let segments: Vec<_> = elf.segments().collect();
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].physical_address(), 0x10_2000);
        assert_eq!(segments[0].memory_size_bytes(), 0x20);
        assert_eq!(
            physical_span(elf.segments().map(SegmentPlacement::from), 4096),
            Some((0x10_2000, 0x10_3000))
        );
    }

    /// The other half of the same wrapper: a refusal comes back as **this loader's sentence**, not
    /// as `static_elf::Error`'s `Debug`. The audience is somebody standing at a machine that will not
    /// boot, so the mapping through [`refusal`] is the behaviour under test rather than an
    /// implementation detail.
    #[test]
    fn a_refused_image_arrives_as_this_loaders_sentence() {
        let bytes = forge(READABLE | WRITABLE | EXECUTABLE, 0x10_2000);
        // Matched rather than unwrapped, so an image accepted by mistake fails with a sentence
        // that says so rather than with a printed `Elf`.
        let sentence = |bytes: &[u8]| match parse(bytes) {
            Ok(_) => panic!("accepted an image that must be refused"),
            Err(why) => why,
        };
        assert!(
            sentence(&bytes).contains("writable-executable"),
            "{}",
            sentence(&bytes)
        );
        assert_eq!(sentence(&[]), refusal(static_elf::Error::TooSmall));
    }

    /// A minimal ELF64 with a section table: a null section, the string table, and one named
    /// section per entry of `names`.
    fn with_sections(names: &[&str]) -> std::vec::Vec<u8> {
        with_sections_of(names, 64)
    }

    /// [`with_sections`] with section headers `entsize` bytes apart, at least the 0x28 this reads.
    fn with_sections_of(names: &[&str], entsize: usize) -> std::vec::Vec<u8> {
        let mut strtab = std::vec![0u8];
        let mut offsets = std::vec![];
        for n in names {
            offsets.push(strtab.len() as u32);
            strtab.extend_from_slice(n.as_bytes());
            strtab.push(0);
        }
        let shstr_name = strtab.len() as u32;
        strtab.extend_from_slice(b".shstrtab\0");
        let shoff = 64 + strtab.len();
        let count = names.len() + 2;
        let mut out = std::vec![0u8; 64];
        out[0x28..0x30].copy_from_slice(&(shoff as u64).to_le_bytes());
        out[0x3a..0x3c].copy_from_slice(&(entsize as u16).to_le_bytes());
        out[0x3c..0x3e].copy_from_slice(&(count as u16).to_le_bytes());
        out[0x3e..0x40].copy_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&strtab);
        let mut header = |name: u32, off: u64, len: u64| {
            let mut h = std::vec![0u8; entsize];
            h[0..4].copy_from_slice(&name.to_le_bytes());
            h[0x18..0x20].copy_from_slice(&off.to_le_bytes());
            h[0x20..0x28].copy_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&h);
        };
        header(0, 0, 0);
        header(shstr_name, 64, strtab.len() as u64);
        for o in offsets {
            header(o, 0, 0);
        }
        out
    }

    #[test]
    fn a_kernel_with_dwarf_sections_is_a_debug_image() {
        assert!(carries_debug_info(&with_sections(&[
            ".text",
            ".debug_info"
        ])));
        assert!(carries_debug_info(&with_sections(&[".debug_line"])));
    }

    #[test]
    fn a_stripped_kernel_is_not() {
        assert!(!carries_debug_info(&with_sections(&[
            ".text", ".rodata", ".symtab"
        ])));
        // A section that merely mentions the word later in its name is not DWARF.
        assert!(!carries_debug_info(&with_sections(&[".not.debug_x"])));
        // No section table at all.
        assert!(!carries_debug_info(&[0u8; 64]));
    }

    /// The smallest section header this reads, 0x28 bytes, is read; one smaller is not.
    #[test]
    fn a_section_table_of_the_smallest_entry_size_is_read() {
        assert!(!carries_debug_info(&with_sections_of(&[".text"], 0x28)));
        assert!(carries_debug_info(&with_sections_of(
            &[".debug_info"],
            0x28
        )));
    }

    /// A string-table index equal to the section count is unreadable even when bytes follow the
    /// table that would parse as one more header: the count bounds the table, not the file.
    #[test]
    fn a_string_table_index_past_the_table_is_unreadable() {
        let mut image = with_sections(&[".text"]);
        let count = u16::from_le_bytes([image[0x3c], image[0x3d]]);
        image[0x3e..0x40].copy_from_slice(&count.to_le_bytes());
        // A copy of the real string table's header, one slot past the end of the table.
        let shoff = image.len() - usize::from(count) * 64;
        let real = image[shoff + 64..shoff + 128].to_vec();
        image.extend_from_slice(&real);
        assert!(carries_debug_info(&image));
    }

    #[test]
    fn a_section_table_that_cannot_be_read_does_not_count_as_stripped() {
        let mut image = with_sections(&[".text"]);
        image.truncate(image.len() - 40);
        assert!(carries_debug_info(&image));
        assert!(carries_debug_info(&[]));
    }
}
