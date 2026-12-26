//! **The pages a generation of the installed-programs table is read into and written in**
//! (milestone 1009 (a generation of the installed-programs table grows past one page)): as many
//! pages as the generation holds, up to `installed_programs::GENERATION_MAXIMUM_PAGES`, carved
//! from the progenitor's table reserve for one use and given back when it ends.
//!
//! Name: provisional, minted 2026-12-02 (UTC) by lane
//! milestone/1009-a-generation-grows-past-one-page.

use super::*;

/// **Where the progenitor reads the live generation**, in its own address space: sixteen pages,
/// clear of every other window it maps (the `0x0f00_0000` pages above, the loader's scratch window
/// at `0x1000_0000`). The page tables behind it come from `own_untyped` once and are reused.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane
/// milestone/1009-a-generation-grows-past-one-page.
pub(super) const LIVE_GENERATION_VIRTUAL_ADDRESS: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x0e00_0000))
    .start()
    .get();

/// **Where the progenitor writes the next generation**, or reads the one a rollback returns to:
/// beside [`LIVE_GENERATION_VIRTUAL_ADDRESS`], in the same two megabytes, so the two share their
/// page tables.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane
/// milestone/1009-a-generation-grows-past-one-page.
pub(super) const NEXT_GENERATION_VIRTUAL_ADDRESS: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x0e10_0000))
    .start()
    .get();

const WINDOW_BYTES: u64 = installed_programs::GENERATION_MAXIMUM_BYTES as u64;

// Both windows hold the bound, do not meet, and end below the first window above them.
const _: () =
    assert!(LIVE_GENERATION_VIRTUAL_ADDRESS + WINDOW_BYTES <= NEXT_GENERATION_VIRTUAL_ADDRESS);
const _: () = assert!(
    NEXT_GENERATION_VIRTUAL_ADDRESS + WINDOW_BYTES <= PROGENITOR_SHELL_OUTPUT_VIRTUAL_ADDRESS
);
const _: () = assert!(
    installed_programs::GENERATION_MAXIMUM_PAGES * PAGE_BYTES
        == installed_programs::GENERATION_MAXIMUM_BYTES
);

/// **Pages carved from a pool and mapped read/write at one window**, given back when dropped.
/// A region returns its pages to the pool only as its most recent carve, so these are held for
/// one request and dropped before anything else is carved from the pool after them.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane
/// milestone/1009-a-generation-grows-past-one-page.
pub(super) struct GenerationPages {
    region: u64,
    window: u64,
    pages: u64,
}

impl GenerationPages {
    /// Carve `bytes` rounded up to whole pages (at least one, at most the bound) from `pool` and
    /// map them at `window`. `None` past the bound, or when the pool or the map refused; whatever
    /// was carved is given back.
    pub(super) fn carve(pool: u64, window: u64, bytes: usize, own_untyped: u64) -> Option<Self> {
        if bytes > installed_programs::GENERATION_MAXIMUM_BYTES {
            return None;
        }
        let pages = bytes.div_ceil(PAGE_BYTES).max(1) as u64;
        let region = memory_region_split(pool, pages).ok()?;
        let carved = Self {
            region,
            window,
            pages,
        };
        for i in 0..pages {
            let page = retype_page_frame(region).ok()?;
            let mapped = map_page_frame(page, window + i * PAGE_BYTES as u64, true, own_untyped);
            // The mapping outlives the capability; the region's destroy revokes both.
            capability_delete(page);
            if !mapped {
                return None;
            }
        }
        Some(carved)
    }

    /// The pages, as bytes.
    pub(super) fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: `carve` mapped `pages` pages read/write from `window`, and they stay mapped until
        // `drop` destroys the region, which the borrow of `self` outlives.
        unsafe {
            core::slice::from_raw_parts_mut(
                self.window as *mut u8,
                self.pages as usize * PAGE_BYTES,
            )
        }
    }

    /// The first page, for a caller whose buffer is one page.
    pub(super) fn page(&mut self) -> &mut [u8; PAGE_BYTES] {
        let bytes: &mut [u8] = &mut self.bytes()[..PAGE_BYTES];
        // `carve` maps at least one page, so the slice is a page long.
        bytes.try_into().unwrap_or_else(|_| unreachable!())
    }
}

impl Drop for GenerationPages {
    fn drop(&mut self) {
        process_builder::memory_region_destroy(self.region);
        capability_delete(self.region);
    }
}

/// **A generation read whole**: its pages and its length.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane
/// milestone/1009-a-generation-grows-past-one-page.
pub(super) struct ReadGeneration {
    pub(super) pages: GenerationPages,
    pub(super) length_bytes: usize,
}

impl ReadGeneration {
    /// The table's bytes.
    pub(super) fn bytes(&mut self) -> &[u8] {
        let length_bytes = self.length_bytes;
        &self.pages.bytes()[..length_bytes]
    }
}

/// **Where a generation is read into and from which pool**: the window, the pool the pages are
/// carved from, and the budget their page tables come from.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane
/// milestone/1009-a-generation-grows-past-one-page.
#[derive(Clone, Copy)]
pub(super) struct Carving {
    pub(super) pool: u64,
    pub(super) window: u64,
    pub(super) own_untyped: u64,
}

impl Carving {
    /// Carve `bytes` at this window; see [`GenerationPages::carve`].
    pub(super) fn carve(self, bytes: usize) -> Option<GenerationPages> {
        GenerationPages::carve(self.pool, self.window, bytes, self.own_untyped)
    }

    /// The same pool at the other window.
    pub(super) fn at(self, window: u64) -> Self {
        Self { window, ..self }
    }
}

/// **Write the next generation with `write`**, into pages sized to the live table and one page
/// more, and when that is too small, once more into the bound. `Err(None)` when no pages could be
/// carved; `Err(Some(e))` is the writer's refusal, `TooSmall` among them when the next generation
/// would pass the bound, which no generation may.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane
/// milestone/1009-a-generation-grows-past-one-page.
pub(super) fn write_next<E>(
    at: Carving,
    live_len: usize,
    mut write: impl FnMut(&mut [u8]) -> Result<usize, E>,
    too_small: impl Fn(&E) -> bool,
) -> Result<ReadGeneration, Option<E>> {
    let bound = installed_programs::GENERATION_MAXIMUM_BYTES;
    let first = (live_len + PAGE_BYTES).min(bound);
    let mut pages = at.carve(first).ok_or(None)?;
    match write(pages.bytes()) {
        Ok(len) => {
            return Ok(ReadGeneration {
                pages,
                length_bytes: len,
            });
        }
        Err(e) if !(too_small(&e) && first < bound) => return Err(Some(e)),
        Err(_) => {}
    }
    // The first carve is the pool's most recent, so it goes back before the bound is carved.
    drop(pages);
    let mut pages = at.carve(bound).ok_or(None)?;
    match write(pages.bytes()) {
        Ok(len) => Ok(ReadGeneration {
            pages,
            length_bytes: len,
        }),
        Err(e) => Err(Some(e)),
    }
}
