//! **What building one image at the progenitor's ceiling costs the progenitor's own address
//! space**: the mapping log it files the build's mappings in. The kernel sizes the progenitor's own
//! region from [`IMAGE_BUILD_LOG_PAGES`], so a ceiling-wide image is built from what the progenitor
//! starts with rather than refused as `SPAWN_FAILED` part way through.
//!
//! While it lays an image, the progenitor holds a read-only view of every frame the caller sent in
//! its scratch window and its own copy of every page in its staging window, both at once. Each of
//! those mappings, and every page table behind them, is a record in the progenitor's mapping log,
//! which its own region pays for (see [`crate::root_growth`] for the log's arithmetic). The page
//! tables themselves come from the progenitor's `own_ut`, which the progenitor budgets separately;
//! only their records land here.
//!
//! Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.

use crate::root_growth::{MAPPING_RECORDS_PER_PAGE, MappingWindow};

/// **The largest image the progenitor builds, in pages** (64 MiB; the image-bound ruling of
/// 2026-12-09 UTC). The progenitor's own build ceiling, kept out of every contract, so a caller
/// learns it only as [`crate::spawn_protocol::SPAWN_TOO_LARGE`] and a later build may raise it.
/// Here so the kernel, which sizes the progenitor's region, and the progenitor, which enforces the
/// ceiling, read the same number.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/spawn-image-ceiling; its value is
/// maintainer provisional. Moved here 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
pub const IMAGE_BUILD_CEILING_PAGES: u64 = 16_384;

/// The bytes in a page, on every architecture this tree builds for.
const PAGE_BYTES: u64 = crate::spawn_protocol::IMAGE_PAGE;

/// **The progenitor's scratch window** (128 MiB from 4 GiB): where it maps a view of each frame of
/// an image. Its cursor wraps, so a build's views can fall anywhere in it and every table it can
/// need is counted. The progenitor checks at compile time that `process_builder::SCRATCH_WINDOW`
/// lies inside this.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
pub const SCRATCH_WINDOW: MappingWindow = MappingWindow::at(4 << 30, (128 << 20) / PAGE_BYTES);

/// **The progenitor's staging window**: where it maps its own copy of an image, a ceiling's worth
/// from the end of [`SCRATCH_WINDOW`]. The progenitor checks at compile time that its staging
/// address and the ceiling lie inside this.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
pub const STAGING_WINDOW: MappingWindow =
    MappingWindow::at((4 << 30) + (128 << 20), IMAGE_BUILD_CEILING_PAGES);

/// **The log pages one ceiling-wide build can hold in the progenitor's own log at once**: a record
/// for each view, each copied page, and every page table behind the scratch and staging windows,
/// [`MAPPING_RECORDS_PER_PAGE`] to a page. Mappings given up free their records for the next build,
/// so this is paid once, not per build.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
pub const IMAGE_BUILD_LOG_PAGES: u64 = (IMAGE_BUILD_CEILING_PAGES
    + SCRATCH_WINDOW.table_pages()
    + IMAGE_BUILD_CEILING_PAGES
    + STAGING_WINDOW.table_pages())
.div_ceil(MAPPING_RECORDS_PER_PAGE);

// A ceiling's views fit in the scratch window, and the log this adds to the progenitor's region
// stays a small part of the 64 MiB it exists to build.
const _: () = assert!(
    IMAGE_BUILD_CEILING_PAGES <= (128 << 20) / PAGE_BYTES
        && IMAGE_BUILD_LOG_PAGES * 16 <= IMAGE_BUILD_CEILING_PAGES
);

#[cfg(test)]
mod tests {
    use super::*;

    /// The records a build holds with its views from `cursor` (a page index into the scratch window,
    /// wrapping) and its copy at the staging window: every page, and every distinct table at each
    /// level below the root that any of them, or any earlier lap of the scratch window, can need.
    fn records_of_a_ceiling_build(cursor: u64) -> u64 {
        let scratch = 4_u64 << 30;
        let scratch_pages = (128 << 20) / PAGE_BYTES;
        let staging = scratch + (128 << 20);
        let views = (0..IMAGE_BUILD_CEILING_PAGES)
            .map(|i| scratch + ((cursor + i) % scratch_pages) * PAGE_BYTES);
        let copy = (0..IMAGE_BUILD_CEILING_PAGES).map(|i| staging + i * PAGE_BYTES);
        // Earlier laps leave a table behind for every page of the scratch window.
        let laps = (0..scratch_pages).map(|i| scratch + i * PAGE_BYTES);
        // Each distinct table, as its level and index; the windows need fewer than 256.
        let mut tables = [(0_u32, 0_u64); 256];
        let mut count = 0;
        for virtual_address in views.chain(copy).chain(laps) {
            for shift in [21_u32, 30, 39] {
                let table = (shift, virtual_address >> shift);
                if !tables[..count].contains(&table) {
                    tables[count] = table;
                    count += 1;
                }
            }
        }
        2 * IMAGE_BUILD_CEILING_PAGES + count as u64
    }

    #[test]
    fn the_log_covers_the_views_the_copy_and_their_tables_wherever_the_cursor_is() {
        let room = IMAGE_BUILD_LOG_PAGES * MAPPING_RECORDS_PER_PAGE;
        for cursor in [0, 1, 511, 512, 16_383, 16_384, 20_000, 32_767] {
            let records = records_of_a_ceiling_build(cursor);
            assert!(
                records <= room,
                "cursor {cursor}: {records} records, room for {room}"
            );
        }
    }

    #[test]
    fn the_staging_window_starts_where_the_scratch_window_ends() {
        assert!(STAGING_WINDOW.covers((4 << 30) + (128 << 20), IMAGE_BUILD_CEILING_PAGES));
        assert!(!STAGING_WINDOW.covers((4 << 30) + (128 << 20), IMAGE_BUILD_CEILING_PAGES + 1));
        assert!(SCRATCH_WINDOW.covers(4 << 30, (128 << 20) / PAGE_BYTES));
    }
}
