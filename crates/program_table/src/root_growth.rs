//! **What the processes built in the progenitor's root region can still cost it**, in pages: the
//! growth margin the root keeps when the progenitor gives the rest of it away (ruled 2026-12-12 UTC,
//! provisionally: user space is not limited to a fixed share of memory, and the pool takes what the
//! root has left less this margin).
//!
//! A process the progenitor builds with the root as its build region has its address space retyped
//! from the root, and the kernel files every mapping that space ever holds in a log paid for by the
//! space's own region: one record per mapped page and per page table, [`MAPPING_RECORDS_PER_PAGE`]
//! records to a log page. Its page tables come from whatever region its map call names, but their
//! records still land in that log. So a root-built process that maps at run time draws log pages
//! from the root for as long as it lives, and the root must keep enough back to cover the most each
//! one can hold mapped at once. Each such process names its run-time windows here, and the program
//! that maps through a window checks at compile time that the window it uses lies inside the one
//! named here.
//!
//! The processes built in the root that map nothing after they start (entropy, the console, the log,
//! input, the sink adapter, the credential service and audit) cost the root nothing more and are not
//! listed. The shell, `domain_name_resolver`, `net_stack` and `login` are.
//!
//! When every process lives in a region of its own (the broker milestone, nifeos/record#590) this
//! margin goes away.
//!
//! Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.

/// **How many mapping records a log page holds**: the kernel's `LOG_ENTRIES`, which is defined from
/// this. `16 + 24 * 170 == 4096`, which the kernel's `LogPage` size assertion holds.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
pub const MAPPING_RECORDS_PER_PAGE: u64 = 170;

/// The bytes in a page this margin counts in, on every architecture this tree builds for.
const PAGE_BYTES: u64 = crate::spawn_protocol::IMAGE_PAGE;

/// **How far each level of page table below the root reaches**, as a shift: 2 MiB, 1 GiB and
/// 512 GiB. Four-level paging has all three below its root; Sv39's three levels need only the first
/// two, so counting three is an over-count there and never an under-count.
const TABLE_SPAN_SHIFTS: [u32; 3] = [21, 30, 39];

/// **A run of addresses a root-built process maps pages into after it starts.** Either fixed (its
/// first address is known, so its page tables are counted span by span) or scattered (a page at an
/// address that moves, so each page is counted as needing a table at every level).
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
#[derive(Clone, Copy)]
pub struct MappingWindow {
    start: Option<u64>,
    pages: u64,
}

impl MappingWindow {
    /// `pages` pages from `start`.
    ///
    /// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
    pub const fn at(start: u64, pages: u64) -> Self {
        Self {
            start: Some(start),
            pages,
        }
    }

    /// `pages` pages at addresses that are not fixed.
    ///
    /// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
    pub const fn scattered(pages: u64) -> Self {
        Self { start: None, pages }
    }

    /// Whether `pages` pages from `start` lie inside this window. A scattered window covers no run.
    ///
    /// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
    pub const fn covers(&self, start: u64, pages: u64) -> bool {
        match self.start {
            Some(first) => {
                start >= first && start + pages * PAGE_BYTES <= first + self.pages * PAGE_BYTES
            }
            None => false,
        }
    }

    /// The most page tables mapping every page of this window can need below the root.
    ///
    /// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
    pub const fn table_pages(&self) -> u64 {
        if self.pages == 0 {
            return 0;
        }
        let mut tables = 0;
        let mut level = 0;
        while level < TABLE_SPAN_SHIFTS.len() {
            tables += match self.start {
                Some(first) => {
                    let shift = TABLE_SPAN_SHIFTS[level];
                    let last = first + self.pages * PAGE_BYTES - 1;
                    (last >> shift) - (first >> shift) + 1
                }
                None => self.pages,
            };
            level += 1;
        }
        tables
    }
}

/// **The log pages one process's windows can cost**: a record for every page and every page table
/// they can hold at once, [`MAPPING_RECORDS_PER_PAGE`] to a page. A log is per address space, so a
/// process's records are rounded up on their own.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
pub const fn mapping_log_pages(windows: &[MappingWindow]) -> u64 {
    let mut records = 0;
    let mut i = 0;
    while i < windows.len() {
        records += windows[i].pages + windows[i].table_pages();
        i += 1;
    }
    records.div_ceil(MAPPING_RECORDS_PER_PAGE)
}

/// **The most pages of a file the shell sends** (64 MiB): the width of the window it writes them
/// through. The shell's own limit, which no contract publishes; the progenitor has a build ceiling
/// of its own and answers `TooLarge` past it (the image-bound ruling of 2026-12-09 UTC).
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/spawn-image-ceiling, as the shell's
/// `IMAGE_WINDOW_PAGES`.
pub const SHELL_IMAGE_WINDOW_PAGES: u64 = 16_384;

/// **The shell's staging window**: a line's argv pages and grant pages, one of each per stage, then
/// its image window.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
pub const SHELL_STAGING_WINDOW: MappingWindow = MappingWindow::at(
    0x0000_0000_0400_0000,
    2 * grant_plan::line::MAXIMUM_STAGES as u64 + SHELL_IMAGE_WINDOW_PAGES,
);

/// **The shell's job frames**: a page per job, never unmapped, refused past the window's end.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
pub const SHELL_JOB_FRAME_WINDOW: MappingWindow =
    MappingWindow::at(0x0000_0000_0100_0000, 0x20_0000 / PAGE_BYTES);

/// **`domain_name_resolver`'s socket page.**
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
pub const RESOLVER_SOCKET_WINDOW: MappingWindow = MappingWindow::at(0x0000_0000_00A0_0000, 1);

/// **`domain_name_resolver`'s client windows**: a page per grant, up to the control contract's
/// `MAXIMUM_GRANTS`, which the resolver checks against this.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
pub const RESOLVER_CLIENT_WINDOW: MappingWindow = MappingWindow::at(0x0000_0000_00B0_0000, 8);

/// **`net_stack`'s socket frames**: a page per socket table entry, sixteen, which `net_stack`
/// checks against this.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
pub const NET_STACK_SOCKET_WINDOW: MappingWindow = MappingWindow::at(0x0000_0000_00A0_0000, 16);

/// **The durable sessions `login` keeps a registration page mapped for**, which `login` checks its
/// `DURABLE_SESSIONS` against.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
pub const LOGIN_DURABLE_PAGES: u64 = 1;

/// **`login`'s pages**: the file service's shared page, the one live channel's staging page (at an
/// address that moves on every connect) and each kept durable session's registration page.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
pub const LOGIN_WINDOW: MappingWindow = MappingWindow::scattered(1 + 1 + LOGIN_DURABLE_PAGES);

/// **The growth margin**: the log pages every root-built process that maps at run time can still
/// draw from the root, summed. The progenitor leaves this much in the root when it splits off the
/// remainder pool, and refuses to go on if the root has less.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
pub const ROOT_GROWTH_MARGIN_PAGES: u64 =
    mapping_log_pages(&[SHELL_STAGING_WINDOW, SHELL_JOB_FRAME_WINDOW])
        + mapping_log_pages(&[RESOLVER_SOCKET_WINDOW, RESOLVER_CLIENT_WINDOW])
        + mapping_log_pages(&[NET_STACK_SOCKET_WINDOW])
        + mapping_log_pages(&[LOGIN_WINDOW]);

// The margin pays for the shell's whole image window, record by record, and is never more than the
// least the shell itself is given: a window that grew past that would be refused here, at build.
const _: () = assert!(
    ROOT_GROWTH_MARGIN_PAGES * MAPPING_RECORDS_PER_PAGE >= SHELL_IMAGE_WINDOW_PAGES
        && ROOT_GROWTH_MARGIN_PAGES <= crate::spawn_protocol::SHELL_BUDGET_PAGES
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_inside_one_span_needs_one_table_per_level() {
        assert_eq!(MappingWindow::at(0x0040_0000, 4).table_pages(), 3);
    }

    #[test]
    fn a_window_across_a_span_boundary_needs_a_second_leaf_table() {
        assert_eq!(MappingWindow::at(0x005F_F000, 2).table_pages(), 4);
    }

    #[test]
    fn a_window_that_ends_on_a_span_boundary_needs_no_table_past_it() {
        assert_eq!(MappingWindow::at(0x0020_0000, 512).table_pages(), 3);
    }

    #[test]
    fn the_windows_hold_the_pages_their_programs_map() {
        // Four stages' argv and grant pages, then the 64 MiB image window.
        assert_eq!(SHELL_STAGING_WINDOW.pages, 8 + 16_384);
        assert_eq!(SHELL_JOB_FRAME_WINDOW.pages, 512);
        // The shared page, the staging page and one durable session's registration page.
        assert_eq!(LOGIN_WINDOW.pages, 3);
    }

    #[test]
    fn the_margin_is_each_root_built_process_s_log_pages_summed() {
        // The shell's 100 and one each for the resolver, `net_stack` and `login`.
        assert_eq!(
            mapping_log_pages(&[SHELL_STAGING_WINDOW, SHELL_JOB_FRAME_WINDOW]),
            100
        );
        assert_eq!(ROOT_GROWTH_MARGIN_PAGES, 100 + 1 + 1 + 1);
    }

    #[test]
    fn a_scattered_page_needs_a_table_at_every_level() {
        assert_eq!(MappingWindow::scattered(2).table_pages(), 6);
    }

    #[test]
    fn the_shell_staging_window_counts_every_page_and_table() {
        // 8 argv and grant pages, 16,384 image pages, 33 leaf tables and one at each level above.
        assert_eq!(SHELL_STAGING_WINDOW.table_pages(), 33 + 1 + 1);
        assert_eq!(
            mapping_log_pages(&[SHELL_STAGING_WINDOW]),
            (8 + 16_384 + 35_u64).div_ceil(170)
        );
    }

    #[test]
    fn covers_takes_a_run_inside_and_refuses_one_past_the_end() {
        let window = MappingWindow::at(0x1000_0000, 4);
        assert!(window.covers(0x1000_1000, 3));
        assert!(!window.covers(0x1000_1000, 4));
        assert!(!MappingWindow::scattered(4).covers(0x1000_0000, 1));
    }
}
