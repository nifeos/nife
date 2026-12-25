//! **An image laid straight into its child** (the image-bound ruling of 2026-12-09 UTC: one
//! copy). The caller's frames, mapped read-only by [`take_frames`], are walked in file order; each
//! page is copied once, into the child's page that holds it, and hashed from that copy, so the
//! digest the installed-programs table is asked about is of the bytes the child runs. A page
//! that feeds two segments, or none, is copied into a page this process keeps and hashed there,
//! and the bytes outside every loadable segment are dropped once hashed. The progenitor keeps no
//! copy of the image and has no pool for one: the child's pages come from the region its caller
//! delegated.
//!
//! The headers are read from the first page, which must hold the whole program header table, and
//! every loadable segment must be congruent (its file offset and address agree modulo a page), so
//! each child page draws from exactly one file page and is filled once.
//!
//! # BUGS
//!
//! - Note segments past [`NOTES_BYTES`] in all are not kept, and the image's notes then read as
//!   malformed, so a program whose notes are well formed but large is refused as a bad image rather
//!   than as one too large.
//! - Every failure to fill or map a child page answers `SPAWN_NO_MEMORY`, including a page-table
//!   failure that is not the held region running out, so the shell can say "too small" of a
//!   region that was large enough.
//!
//! Name: provisional, minted 2026-12-09 (UTC) by lane/spawn-image-ceiling.

use core::cell::UnsafeCell;

use super::*;

/// The page size the image is laid in.
const PAGE: u64 = spawn_protocol::IMAGE_PAGE;

/// **The most bytes of `PT_NOTE` segments an image laid here may carry**, all of them together.
/// The notes are read after the build is decided on, from this process's copy, so they are kept
/// as they pass. An image whose notes are larger reads as one with a malformed note, and is
/// refused by its manifest. A program's notes are a few hundred bytes.
const NOTES_BYTES: usize = 8192;

/// The most `PT_NOTE` segments an image laid here may carry.
const NOTE_SEGMENTS: usize = 8;

/// One page this process keeps, aligned as a page.
#[repr(C, align(4096))]
struct PageBuffer([u8; PAGE as usize]);

/// Where each kept note segment is: its place in [`LoaderBuffers::notes`], its file range, and its
/// `p_align`.
#[derive(Clone, Copy)]
struct KeptNote {
    at: usize,
    offset: u64,
    length_bytes: u64,
    alignment: u64,
}

/// One loadable segment, as its header gave it.
#[derive(Clone, Copy)]
struct Placed {
    offset: u64,
    file_size_bytes: u64,
    virtual_address: u64,
    memory_size_bytes: u64,
    mode: u64,
}

impl Placed {
    const NONE: Self = Self {
        offset: 0,
        file_size_bytes: 0,
        virtual_address: 0,
        memory_size_bytes: 0,
        mode: 0,
    };

    /// The child address of the byte at file offset `offset`, which the segment holds.
    fn virtual_address_of(&self, offset: u64) -> u64 {
        self.virtual_address + (offset - self.offset)
    }
}

/// The most program headers a file may have (`static_elf`'s own bound), so the most loadable
/// segments.
const SEGMENTS: usize = 64;

/// **What the loader keeps between pages and after them**: the image's first page, a page for a
/// file page that does not go to one child page whole, the loadable segments, and the notes.
struct LoaderBuffers {
    head: PageBuffer,
    bounce: PageBuffer,
    segments: [Placed; SEGMENTS],
    segment_count: usize,
    notes: [u8; NOTES_BYTES],
    kept: [KeptNote; NOTE_SEGMENTS],
    kept_count: usize,
    /// The notes did not fit. [`static_elf::Headers::parse`] has already refused a note segment
    /// that lies past the end of the file.
    notes_refused: bool,
}

/// The one set of [`LoaderBuffers`]. The progenitor has one thread, and one image is laid at a
/// time: [`load_image`] writes it, and the [`LaidImage`] it returns reads it until it is dropped,
/// before the next request is read.
struct LoaderCell(UnsafeCell<LoaderBuffers>);

// SAFETY: the progenitor runs on one thread, so the cell is never reached from two at once.
unsafe impl Sync for LoaderCell {}

static LOADER: LoaderCell = LoaderCell(UnsafeCell::new(LoaderBuffers {
    head: PageBuffer([0; PAGE as usize]),
    bounce: PageBuffer([0; PAGE as usize]),
    segments: [Placed::NONE; SEGMENTS],
    segment_count: 0,
    notes: [0; NOTES_BYTES],
    kept: [KeptNote {
        at: 0,
        offset: 0,
        length_bytes: 0,
        alignment: 0,
    }; NOTE_SEGMENTS],
    kept_count: 0,
    notes_refused: false,
}));

/// **The notes a program declares, read from its file or its laid copy**: what the endowment, the
/// interface check and the resolver grants read, whichever way the program was loaded.
pub(super) trait Notes {
    /// The descriptor of the one note owned by `owner` with type `kind`, `None` if there is no
    /// such note, and `Err` for a malformed note, a duplicate, or notes that could not be kept.
    fn note(&self, owner: &[u8], kind: u32) -> Result<Option<&[u8]>, ()>;
}

impl Notes for static_elf::Elf<'_> {
    fn note(&self, owner: &[u8], kind: u32) -> Result<Option<&[u8]>, ()> {
        static_elf::Elf::note(self, owner, kind).map_err(|_| ())
    }
}

/// **An image whose segments are in its child**: the child's address space, not yet consumed, the
/// entry point, and the notes kept as the pages passed. Dropping it deletes the address space
/// unless [`LaidImage::finish`] took it; the pages stay in the caller's region until the caller
/// destroys it.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/spawn-image-ceiling.
pub(super) struct LaidImage {
    address_space: core::cell::Cell<Option<u64>>,
    entry: u64,
}

impl LaidImage {
    /// **Build the rest of the child** in `region`, the one the segments were laid in, through
    /// `process_builder::finish_child`. The address space is consumed either way.
    pub(super) fn finish(
        &self,
        own_ut: u64,
        region: u64,
        endow: &ChildEndowment,
    ) -> Option<supervision_contract::Child> {
        let address_space = self.address_space.take()?;
        process_builder::finish_child(own_ut, region, address_space, self.entry, endow).ok()
    }
}

impl Drop for LaidImage {
    fn drop(&mut self) {
        if let Some(address_space) = self.address_space.take() {
            capability_delete(address_space);
        }
    }
}

impl Notes for LaidImage {
    fn note(&self, owner: &[u8], kind: u32) -> Result<Option<&[u8]>, ()> {
        // SAFETY: `load_image` finished writing the buffers before it returned this image, and the
        // next `load_image` runs only after this image is dropped (`LOADER`'s doc). The borrow
        // lives no longer than `&self`.
        let buffers = unsafe { &*LOADER.0.get() };
        if buffers.notes_refused {
            return Err(());
        }
        let mut search = static_elf::NoteSearch::new(owner, kind);
        let mut found = None;
        for kept in &buffers.kept[..buffers.kept_count] {
            let bytes = &buffers.notes[kept.at..kept.at + kept.length_bytes as usize];
            if let Some(descriptor) = search.segment(bytes, kept.alignment).map_err(|_| ())? {
                found = Some(descriptor);
            }
        }
        Ok(found)
    }
}

/// **A program the spawn service can build a job from**: one the image carries, parsed in place,
/// or an image its caller sent, laid in its child already.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/spawn-image-ceiling.
#[derive(Clone, Copy)]
pub(super) enum Buildable<'a> {
    Parsed(&'a static_elf::Elf<'a>),
    Laid(&'a LaidImage),
}

impl Buildable<'_> {
    /// **Build the child in `region`**: the whole of it for a parsed program, the rest of it for a
    /// laid image, whose segments are in `region` already.
    pub(super) fn build(
        self,
        own_ut: u64,
        region: u64,
        endow: &ChildEndowment,
    ) -> Option<supervision_contract::Child> {
        match self {
            Self::Parsed(elf) => build_child(own_ut, region, elf, endow).ok(),
            Self::Laid(image) => image.finish(own_ut, region, endow),
        }
    }
}

impl Notes for Buildable<'_> {
    fn note(&self, owner: &[u8], kind: u32) -> Result<Option<&[u8]>, ()> {
        match self {
            Self::Parsed(elf) => Notes::note(*elf, owner, kind),
            Self::Laid(image) => image.note(owner, kind),
        }
    }
}

/// **What laying an image came to**: the digest of every byte of the file, taken from this
/// process's copies in file order, and the laid image or the refusal that stopped it. The digest
/// is whole even when the image was refused, so an unvouched image is answered as unvouched
/// before any other refusal is.
pub(super) struct Loaded {
    pub(super) digest: measured_boot::Digest,
    pub(super) laid: Result<LaidImage, (u64, u64, u64)>,
}

/// **Whether an image of `pages` pages is larger than the progenitor builds**
/// ([`IMAGE_BUILD_CEILING_PAGES`]).
pub(super) const fn above_ceiling(pages: u64) -> bool {
    pages > IMAGE_BUILD_CEILING_PAGES
}

/// The refusal for an image larger than the progenitor builds.
const TOO_LARGE: (u64, u64, u64) = (spawn_protocol::SPAWN_TOO_LARGE, 0, 0);
/// The refusal for an image the caller's region could not hold.
const NO_MEMORY: (u64, u64, u64) = (spawn_protocol::SPAWN_NO_MEMORY, 0, 0);
/// The refusal for an image that is not one this loader lays.
const FAILED: (u64, u64, u64) = (spawn_protocol::SPAWN_FAILED, 0, 0);

/// **Lay the image in `frames` (`len` bytes) into a child built from `region`**, hashing every
/// byte as it is copied. Every view [`take_frames`] mapped is given up, whatever the outcome.
/// `Err` when there is nothing to hash: a frame did not arrive or did not map, or the image is
/// larger than [`IMAGE_BUILD_CEILING_PAGES`]. `own_ut` pays for the scratch mappings.
#[inline(never)]
pub(super) fn load_image(
    frames: &Frames,
    len: u64,
    own_ut: u64,
    region: u64,
) -> Result<Loaded, (u64, u64, u64)> {
    let view = |i: u64| scratch_page(FRAME_VIEWS[i as usize].load(Relaxed));
    if !frames.ok || frames.views != frames.pages {
        for i in 0..frames.views {
            process_builder::give_up_own_page(view(i));
        }
        return Err(if above_ceiling(frames.pages) {
            TOO_LARGE
        } else {
            FAILED
        });
    }
    // SAFETY: one image is laid at a time on the progenitor's one thread, and no `LaidImage` from
    // an earlier request is alive (`LOADER`'s doc), so nothing else borrows the buffers.
    let buffers = unsafe { &mut *LOADER.0.get() };
    let head_bytes = len.min(PAGE) as usize;
    // SAFETY: `take_frames` mapped view 0 read-only, a page, and it stays mapped until it is given
    // up just below; `head` is this process's own page.
    unsafe {
        core::ptr::copy_nonoverlapping(
            view(0) as *const u8,
            buffers.head.0.as_mut_ptr(),
            head_bytes,
        );
    }
    process_builder::give_up_own_page(view(0));
    let mut hash = measured_boot::Sha256::new();
    let mut laying = Laying::start(buffers, len, region);
    for page in 0..frames.pages {
        let at = page * PAGE;
        let bytes = (len - at).min(PAGE) as usize;
        if page > 0 {
            laying.page(
                buffers,
                &mut hash,
                (own_ut, region),
                (at, bytes),
                view(page),
            );
            process_builder::give_up_own_page(view(page));
        } else {
            laying.head(buffers, &mut hash, (own_ut, region), bytes);
        }
    }
    laying.zero_tails(buffers, (own_ut, region));
    let digest = hash.finalize();
    let laid = match laying.state {
        Ok((address_space, entry)) => Ok(LaidImage {
            address_space: core::cell::Cell::new(Some(address_space)),
            entry,
        }),
        Err((refusal, address_space)) => {
            if let Some(a) = address_space {
                capability_delete(a);
            }
            Err(refusal)
        }
    };
    Ok(Loaded { digest, laid })
}

/// **A refusal while laying**: the three-word answer, and the address space to delete when one was
/// made.
type Refusal = ((u64, u64, u64), Option<u64>);

/// **The walk's state**: the address space and entry while every page has gone in, or the refusal
/// and the address space to delete once one has not.
struct Laying {
    state: Result<(u64, u64), Refusal>,
}

impl Laying {
    /// Read the headers from the first page, keep the segments and the note segments' places,
    /// check the image's band, and make the child's address space.
    fn start(buffers: &mut LoaderBuffers, len: u64, region: u64) -> Self {
        buffers.segment_count = 0;
        buffers.kept_count = 0;
        buffers.notes_refused = false;
        let head = &buffers.head.0[..len.min(PAGE) as usize];
        let Ok(headers) = static_elf::Headers::parse(head, len) else {
            return Self::refused(FAILED);
        };
        let (mut low, mut high) = (u64::MAX, 0);
        for segment in headers.loadable_headers() {
            let start = segment.virtual_address() & !(PAGE - 1);
            let Some(end) = segment
                .virtual_address()
                .checked_add(segment.memory_size_bytes())
                .and_then(|e| e.checked_next_multiple_of(PAGE))
            else {
                return Self::refused(TOO_LARGE);
            };
            low = low.min(start);
            high = high.max(end);
            buffers.segments[buffers.segment_count] = Placed {
                offset: segment.offset(),
                file_size_bytes: segment.file_size_bytes(),
                virtual_address: segment.virtual_address(),
                memory_size_bytes: segment.memory_size_bytes(),
                mode: process_builder::segment_mode(segment.flags()),
            };
            buffers.segment_count += 1;
        }
        match moho_abi::layout::check_image(
            memory_address_kinds::VirtualCpuAddress::new(low),
            memory_address_kinds::VirtualCpuAddress::new(high),
        ) {
            Ok(()) => {}
            Err(moho_abi::layout::Error::TooLarge { .. }) => return Self::refused(TOO_LARGE),
            Err(_) => return Self::refused(FAILED),
        }
        let mut at = 0usize;
        if let Ok(notes) = static_elf::NoteSegments::from_head(head) {
            for note in notes {
                let fits = note.range(len as usize).is_ok()
                    && buffers.kept_count < NOTE_SEGMENTS
                    && note.file_size_bytes() <= (NOTES_BYTES - at) as u64;
                if !fits {
                    buffers.notes_refused = true;
                    break;
                }
                buffers.kept[buffers.kept_count] = KeptNote {
                    at,
                    offset: note.offset(),
                    length_bytes: note.file_size_bytes(),
                    alignment: note.alignment(),
                };
                buffers.kept_count += 1;
                at += note.file_size_bytes() as usize;
            }
        }
        let entry = headers.entry();
        match retype_into_kernel_object_from(region, moho_abi::object_type::ADDRESS_SPACE) {
            Ok(address_space) => Self {
                state: Ok((address_space, entry)),
            },
            Err(()) => Self::refused(NO_MEMORY),
        }
    }

    /// A walk refused before the address space was made: every page is still hashed.
    const fn refused(refusal: (u64, u64, u64)) -> Self {
        Self {
            state: Err((refusal, None)),
        }
    }

    /// The first page: already this process's copy, so it is hashed and handed to each segment
    /// that holds part of it.
    fn head(
        &mut self,
        buffers: &mut LoaderBuffers,
        hash: &mut measured_boot::Sha256,
        regions: (u64, u64),
        bytes: usize,
    ) {
        let LoaderBuffers {
            head,
            segments,
            segment_count,
            notes,
            kept,
            kept_count,
            ..
        } = buffers;
        let copy = &head.0[..bytes];
        hash.update(copy);
        keep_notes(notes, &kept[..*kept_count], 0, copy);
        self.split(&segments[..*segment_count], &head.0, regions, (0, bytes));
    }

    /// A page past the first, at file offset `at`, `bytes` long, mapped read-only at `theirs`.
    /// A page one segment holds whole is copied straight into its child page and hashed there;
    /// any other is copied into a page of this process's, hashed there, and split.
    fn page(
        &mut self,
        buffers: &mut LoaderBuffers,
        hash: &mut measured_boot::Sha256,
        regions: (u64, u64),
        (at, bytes): (u64, usize),
        theirs: u64,
    ) {
        // SAFETY: `take_frames` mapped `theirs` read-only, a page, and the caller gives it up only
        // after this returns; the sender may write it meanwhile, which is why every byte that is
        // hashed or run is read from a copy of this process's.
        let source = unsafe { core::slice::from_raw_parts(theirs as *const u8, bytes) };
        let LoaderBuffers {
            bounce,
            segments,
            segment_count,
            notes,
            kept,
            kept_count,
            ..
        } = buffers;
        let segments = &segments[..*segment_count];
        let kept = &kept[..*kept_count];
        if let (Some(segment), Ok((address_space, _))) =
            (whole_page_segment(segments, at, bytes), self.state)
        {
            let mut hashed = false;
            let filled = process_builder::fill_child_page(
                regions.0,
                regions.1,
                address_space,
                segment.virtual_address_of(at),
                segment.mode,
                |page| {
                    page[..bytes].copy_from_slice(source);
                    let copy = &page[..bytes];
                    hash.update(copy);
                    keep_notes(notes, kept, at, copy);
                    hashed = true;
                    Ok(())
                },
            );
            if filled.is_err() {
                self.refuse(NO_MEMORY);
            }
            if hashed {
                return;
            }
        }
        bounce.0[..bytes].copy_from_slice(source);
        let copy = &bounce.0[..bytes];
        hash.update(copy);
        keep_notes(notes, kept, at, copy);
        self.split(segments, &bounce.0, regions, (at, bytes));
    }

    /// Copy each segment's part of a page this process holds (`copy`, file offset `at`, `bytes`
    /// long) into the child page that part belongs to.
    fn split(
        &mut self,
        segments: &[Placed],
        copy: &[u8; PAGE as usize],
        regions: (u64, u64),
        (at, bytes): (u64, usize),
    ) {
        let end = at + bytes as u64;
        for segment in segments {
            let Ok((address_space, _)) = self.state else {
                return;
            };
            let (low, high) = (
                segment.offset.max(at),
                (segment.offset + segment.file_size_bytes).min(end),
            );
            if low >= high {
                continue;
            }
            let (within, length) = ((low - at) as usize, (high - low) as usize);
            let filled = process_builder::fill_child_page(
                regions.0,
                regions.1,
                address_space,
                segment.virtual_address_of(low) & !(PAGE - 1),
                segment.mode,
                |page| {
                    // Congruent: the byte at file offset `low` sits at the same place in its child
                    // page as in its file page.
                    page[within..within + length].copy_from_slice(&copy[within..within + length]);
                    Ok(())
                },
            );
            if filled.is_err() {
                self.refuse(NO_MEMORY);
            }
        }
    }

    /// **Zero each segment's pages past its file bytes**: its `.bss`, which no file page fills.
    fn zero_tails(&mut self, buffers: &LoaderBuffers, regions: (u64, u64)) {
        for segment in &buffers.segments[..buffers.segment_count] {
            let mut page = if segment.file_size_bytes == 0 {
                segment.virtual_address & !(PAGE - 1)
            } else {
                (segment.virtual_address + segment.file_size_bytes).next_multiple_of(PAGE)
            };
            let end = (segment.virtual_address + segment.memory_size_bytes).next_multiple_of(PAGE);
            while page < end {
                let Ok((address_space, _)) = self.state else {
                    return;
                };
                let filled = process_builder::fill_child_page(
                    regions.0,
                    regions.1,
                    address_space,
                    page,
                    segment.mode,
                    |_| Ok(()),
                );
                if filled.is_err() {
                    self.refuse(NO_MEMORY);
                }
                page += PAGE;
            }
        }
    }

    /// Stop laying, keeping the address space for the caller to delete. The first refusal stands.
    fn refuse(&mut self, refusal: (u64, u64, u64)) {
        if let Ok((address_space, _)) = self.state {
            self.state = Err((refusal, Some(address_space)));
        }
    }
}

/// **The one segment that holds the whole of the file page at `at` (`bytes` long) when no other
/// segment holds any of it**; `None` for a page two segments share, one holds in part, or none
/// holds.
fn whole_page_segment(segments: &[Placed], at: u64, bytes: usize) -> Option<Placed> {
    let end = at + bytes as u64;
    let mut found = None;
    for segment in segments {
        let (start, stop) = (segment.offset, segment.offset + segment.file_size_bytes);
        if stop <= at || start >= end {
            continue;
        }
        if found.is_some() || start > at || stop < end {
            return None;
        }
        found = Some(*segment);
    }
    found
}

/// **Keep the parts of the note segments in `copy`**, the file bytes from offset `at`, in `notes`
/// at each kept segment's place.
fn keep_notes(notes: &mut [u8; NOTES_BYTES], kept: &[KeptNote], at: u64, copy: &[u8]) {
    let end = at + copy.len() as u64;
    for note in kept {
        let (low, high) = (
            note.offset.max(at),
            (note.offset + note.length_bytes).min(end),
        );
        if low >= high {
            continue;
        }
        let into = note.at + (low - note.offset) as usize;
        notes[into..into + (high - low) as usize]
            .copy_from_slice(&copy[(low - at) as usize..(high - at) as usize]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **The build ceiling is the one size check** (the image-bound ruling of 2026-12-09 UTC): an
    /// image of the ceiling's pages is built, one page more is refused as too large, and 4 MiB, the
    /// bound the contract published before, is well under it.
    #[test]
    fn above_ceiling_refuses_one_page_past_the_ceiling() {
        assert!(!above_ceiling(IMAGE_BUILD_CEILING_PAGES));
        assert!(above_ceiling(IMAGE_BUILD_CEILING_PAGES + 1));
        assert!(!above_ceiling(1024 + 1));
        assert!(!above_ceiling(1));
        assert_eq!(TOO_LARGE.0, spawn_protocol::SPAWN_TOO_LARGE);
        assert_eq!(NO_MEMORY.0, spawn_protocol::SPAWN_NO_MEMORY);
    }
}
