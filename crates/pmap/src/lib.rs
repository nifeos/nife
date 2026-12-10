//! **`pmap`: what a process's mappings are when there is no `/proc/pid/maps`**
//! (`nifeos/record:notes/process-view.md`). The program's logic, lifted out to run on the host;
//! `components/src/pmap.rs` is the system call and the two output streams. It is handed a function that
//! reads one mapping through `moho_abi::address_space::LIST`, which needs `ENUMERATE` where `MAP_INTO`
//! needs `WRITE` (§114 (`pmap` gets its listing)), so it cannot widen the space or learn that
//! another exists. [`collect`] takes the whole listing before anything prints, and the answers are
//! `ps`'s three. `LIST` names one page at a time, in rising address order, and [`collect`] merges
//! neighbors of one kind into a range, as OpenBSD's `procmap` prints one line per map entry
//! rather than per page. See `nifeos/record:notes/process-view/address-space-enumeration.md`.

//! # BUGS
//!
//! - A `DeviceFrame` mapping reads as `rw-`; the flags carry no device bit this crate can see.
//! - A range is a run of pages, not a mapping as it was made: two mappings of one kind that touch
//!   print as one line, and the kernel keeps no record of where one ended.
//! - Nothing at the prompt grants this program an address space (no manifest field, no wiring),
//!   though since §249 (a running address space stays nameable) a builder can keep a copy.
//!
//! Name: ratified 2026-08-23 (calef): the name every reader knows, shared with
//! `components/src/pmap.rs` as one thing split at the IO boundary.

#![cfg_attr(not(test), no_std)]

/// The widest address space a listing can produce in one call: the kernel's whole thread table's
/// worth of page-table overhead plus content pages, rounded generously.
///
/// Unlike `ps::MAXIMUM_ROWS`, which is exactly the kernel's thread table (`sched::MAXIMUM_THREADS`)
/// and so makes truncation *unreachable*, there is no equally tight bound on one process's own
/// mapping count: a space's own budget (its backing region) is the only limit, and that is a
/// runtime quantity, not a compile-time one. `MAXIMUM_ROWS` is sized generously (256) rather than
/// exactly, and truncation is a real, reachable, and reported case here in a way it is not for
/// `ps`. See `BUGS` and [`Listing::is_complete`].
///
/// Name: ratified 2026-10-27 (#2797).
pub const MAXIMUM_ROWS: usize = 256;

/// `moho_abi::address_space::UNMAPPED_GAP` (`nifeos/moho_abi@8458b07b3b`): the kind `LIST`
/// answers when it read its budget of page-table entries before a page, so nothing is mapped from
/// the cursor up to the address it hands back. Held here until nife's `moho_abi` pin reaches that
/// commit (nifeos/nife#4712), which replaces it with the crate's own.
///
/// Name: provisional, minted 2026-12-10 (UTC) by milestone/1248-list-cursor-is-a-user-address.
pub const UNMAPPED_GAP: u64 = 3;

/// One line of the listing: a run of pages mapped one way, and how they may be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Row {
    /// The virtual address the run starts at, in the space the capability names.
    pub va: u64,
    /// The address just past the run's last page.
    ///
    /// Name: provisional, minted 2026-12-10 (UTC) by milestone/1248-list-cursor-is-a-user-address.
    pub end: u64,
    /// One of `moho_abi::address_space`'s `MAP_READ_ONLY`/`MAP_READ_WRITE`/`MAP_CODE` codes.
    pub kind: u64,
}

/// A finished walk of one address space: the rows, and whatever went wrong.
///
/// Built by [`collect`], which is the only constructor, so a `Listing` always describes a walk
/// that really happened. `ps::Survey`'s shape verbatim, one object type over.
pub struct Listing<'a> {
    rows: &'a [Row],
    refused: Option<i64>,
    stalled: bool,
    truncated: bool,
}

/// **Walk an address space to its end and keep what it says.**
///
/// `read(cursor)` is one `moho_abi::address_space::LIST`: it answers `(next_cursor, va, kind)`, where
/// a negative first word is a refusal, `moho_abi::survey::DONE` means the walk is over, and the kind
/// [`UNMAPPED_GAP`] says only where to resume. A page that starts where the last row ends, with
/// the same kind, widens that row. `ps::collect`'s shape, including its termination guarantee: a
/// cursor that does not advance, or a page below the cursor asked about, ends the walk as stalled,
/// so this function is total for every reader, which makes every case here reachable from a host
/// test.
///
/// # Examples
///
/// ```
/// use pmap::{MAXIMUM_ROWS, Row, collect};
///
/// // Two code pages side by side: each answer names the page and the address after it.
/// let mut reader = |cursor: u64| match cursor {
///     0 => (0x40_1000, 0x40_0000, moho_abi::address_space::MAP_CODE),
///     0x40_1000 => (0x40_2000, 0x40_1000, moho_abi::address_space::MAP_CODE),
///     _ => (moho_abi::survey::DONE as i64, 0, 0),
/// };
/// let mut rows = [Row::default(); MAXIMUM_ROWS];
/// let listing = collect(&mut rows, &mut reader);
/// assert_eq!(listing.rows().len(), 1);
/// assert_eq!((listing.rows()[0].va, listing.rows()[0].end), (0x40_0000, 0x40_2000));
///
/// let mut text = Vec::new();
/// listing.write_report(&mut |b| text.extend_from_slice(b));
/// assert!(String::from_utf8(text).unwrap().contains("r-x"));
/// ```
pub fn collect<'a>(
    rows: &'a mut [Row],
    read: &mut dyn FnMut(u64) -> (i64, u64, u64),
) -> Listing<'a> {
    let mut n = 0usize;
    let mut refused = None;
    let mut stalled = false;
    let mut truncated = false;
    let mut cursor = 0u64;
    loop {
        let (next, va, kind) = read(cursor);
        if next < 0 {
            refused = Some(next);
            break;
        }
        let next = next as u64;
        if next == moho_abi::survey::DONE {
            break;
        }
        if next <= cursor || (kind != UNMAPPED_GAP && (va < cursor || va >= next)) {
            stalled = true;
            break;
        }
        if kind != UNMAPPED_GAP {
            let widens = n > 0 && rows[n - 1].end == va && rows[n - 1].kind == kind;
            if widens {
                rows[n - 1].end = next;
            } else if n == rows.len() {
                truncated = true;
                break;
            } else {
                rows[n] = Row {
                    va,
                    end: next,
                    kind,
                };
                n += 1;
            }
        }
        cursor = next;
    }
    Listing {
        rows: &rows[..n],
        refused,
        stalled,
        truncated,
    }
}

impl Listing<'_> {
    /// The rows, in rising address order, as the kernel walks the space's tables.
    pub fn rows(&self) -> &[Row] {
        self.rows
    }

    /// Was this a refusal? Same meaning as `ps::Survey::is_refused`.
    pub fn is_refused(&self) -> bool {
        self.refused.is_some() || self.stalled
    }

    /// Is this listing the whole space? Same meaning as `ps::Survey::is_complete`.
    pub fn is_complete(&self) -> bool {
        !self.is_refused() && !self.truncated
    }

    /// What there is to complain about, or `None` when the walk succeeded and found mappings.
    /// `ps::Survey::complaint`'s shape verbatim.
    pub fn complaint(&self) -> Option<&'static str> {
        if self.stalled {
            return Some("the listing did not advance; the result is incomplete");
        }
        if let Some(code) = self.refused {
            return Some(refusal(code));
        }
        if self.truncated {
            return Some("the listing buffer filled; this address space has more mapped");
        }
        if self.rows.is_empty() {
            // Not an error: the caller held the capability and was allowed to look, and there was
            // nothing mapped (or, per this crate's BUGS, the space's registry entry is already
            // gone). Either way the answer is honestly "nothing", not "refused".
            return Some("this address space has nothing mapped");
        }
        None
    }

    /// Everything to complain about, said before a byte of output (DECISIONS §67).
    pub fn write_diagnostics(&self, out: &mut dyn FnMut(&[u8])) {
        if let Some(clause) = self.complaint() {
            out(b"pmap: ");
            out(clause.as_bytes());
            out(b"\n");
        }
    }

    /// The table itself, on the output stream. Nothing at all on a refusal.
    pub fn write_report(&self, out: &mut dyn FnMut(&[u8])) {
        if !self.is_complete() || self.rows.is_empty() {
            return;
        }
        out(b"         START             END  PERM\n");
        for row in self.rows() {
            write_va(row.va, out);
            out(b"  ");
            write_va(row.end, out);
            out(b"  ");
            out(kind_name(row.kind).as_bytes());
            out(b"\n");
        }
    }
}

/// What a `moho_abi::address_space` kind code is called in the listing: the three permission letters a reader
/// of any Unix `pmap`/`/proc/pid/maps` already knows, `r--`/`rw-`/`r-x`. An unknown code prints as
/// `???` rather than panicking, the same defensiveness `ps::state_name` has for a kernel newer than
/// this program.
pub const fn kind_name(kind: u64) -> &'static str {
    match kind {
        moho_abi::address_space::MAP_READ_ONLY => "r--",
        moho_abi::address_space::MAP_READ_WRITE => "rw-",
        moho_abi::address_space::MAP_CODE => "r-x",
        _ => "???",
    }
}

/// What a negated `moho_abi::Error` means to somebody who typed `pmap`. `ps::refusal`'s catalogue, one
/// object type over.
pub fn refusal(code: i64) -> &'static str {
    match moho_abi::Error::try_from(code).ok() {
        Some(moho_abi::Error::NoSuchSlot) => "this process holds no address-space capability",
        Some(moho_abi::Error::NotPermitted) => {
            "this address space may be mapped into, but not looked at: no ENUMERATE"
        }
        Some(moho_abi::Error::WrongObject) => "the capability granted here is not an address space",
        Some(moho_abi::Error::Gone) => "the address space this named has been destroyed",
        _ => "the address space could not be read",
    }
}

/// A virtual address, right-aligned in fourteen hex columns (`0x` plus sixteen digits and a margin
/// to spare): wide enough for the full 48-bit user half this kernel's `Half::Low` admits, without
/// ever truncating a real one.
fn write_va(va: u64, out: &mut dyn FnMut(&[u8])) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut buf = [0u8; 18];
    buf[0] = b'0';
    buf[1] = b'x';
    for i in 0..16 {
        buf[17 - i] = HEX[((va >> (i * 4)) & 0xf) as usize];
    }
    // Strip leading zero digits after the `0x`, keeping at least one.
    let mut start = 2;
    while start < 17 && buf[start] == b'0' {
        start += 1;
    }
    let digits = &buf[start..];
    for _ in 0..(14usize.saturating_sub(2 + digits.len())) {
        out(b" ");
    }
    out(b"0x");
    out(digits);
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: u64 = 0x1000;

    /// A reader over a canned space of `(address, kind)` pages, as the kernel answers: the first
    /// page at or above the cursor and the address after it, then done.
    fn space(pages: &'static [(u64, u64)]) -> impl FnMut(u64) -> (i64, u64, u64) {
        move |cursor: u64| match pages.iter().filter(|&&(va, _)| va >= cursor).min() {
            Some(&(va, kind)) => ((va + PAGE) as i64, va, kind),
            None => (moho_abi::survey::DONE as i64, 0, 0),
        }
    }

    fn shown(f: impl FnOnce(&mut dyn FnMut(&[u8]))) -> String {
        let mut v = Vec::new();
        f(&mut |b| v.extend_from_slice(b));
        String::from_utf8(v).unwrap()
    }

    /// Every kind has its three letters, and the one with no test of its own (`MAP_READ_ONLY`) cannot be
    /// deleted into `???`.
    #[test]
    fn every_kind_has_its_permission_letters() {
        assert_eq!(kind_name(moho_abi::address_space::MAP_READ_ONLY), "r--");
        assert_eq!(kind_name(moho_abi::address_space::MAP_READ_WRITE), "rw-");
        assert_eq!(kind_name(moho_abi::address_space::MAP_CODE), "r-x");
        assert_eq!(kind_name(u64::MAX), "???");
    }

    /// Each refusal is explained in its own words, not folded into the generic last line.
    #[test]
    fn each_refusal_is_explained_in_its_own_words() {
        let say = |e: moho_abi::Error| refusal(e as i64);
        assert!(say(moho_abi::Error::NoSuchSlot).contains("holds no address-space capability"));
        assert!(say(moho_abi::Error::WrongObject).contains("not an address space"));
        assert!(say(moho_abi::Error::NotPermitted).contains("no ENUMERATE"));
        assert!(say(moho_abi::Error::Gone).contains("destroyed"));
        assert!(refusal(0).contains("could not be read"));
    }

    /// The address column is right-aligned in fourteen columns, and an address of zero keeps its
    /// one digit rather than stripping all of them.
    #[test]
    fn an_address_is_aligned_and_zero_keeps_a_digit() {
        let va = |v| shown(|o| write_va(v, o));
        assert_eq!(va(0), "           0x0");
        assert_eq!(va(0x40_0000), "      0x400000");
        assert_eq!(va(0x1234), "        0x1234");
        assert_eq!(va(0xffff_ffff_ffff), "0xffffffffffff");
        assert_eq!(va(u64::MAX), "0xffffffffffffffff");
    }

    #[test]
    fn a_space_walks_to_its_end() {
        let mut rows = [Row::default(); MAXIMUM_ROWS];
        let l = collect(
            &mut rows,
            &mut space(&[
                (0x0040_0000, moho_abi::address_space::MAP_CODE),
                (0x0050_0000, moho_abi::address_space::MAP_READ_WRITE),
                (0x0060_0000, moho_abi::address_space::MAP_READ_ONLY),
            ]),
        );
        assert!(!l.is_refused());
        assert_eq!(l.rows().len(), 3);
        assert_eq!(
            l.rows()[2],
            Row {
                va: 0x0060_0000,
                end: 0x0060_1000,
                kind: moho_abi::address_space::MAP_READ_ONLY
            }
        );
    }

    /// **The claim the whole program exists to make**, `ps`'s test verbatim, one object type over:
    /// an empty space and a refused one must not produce the same thing on any stream.
    #[test]
    fn an_empty_space_and_a_refusal_are_different_answers() {
        let mut rows_a = [Row::default(); MAXIMUM_ROWS];
        let empty = collect(&mut rows_a, &mut space(&[]));
        let mut rows_b = [Row::default(); MAXIMUM_ROWS];
        let refused = collect(&mut rows_b, &mut |_| {
            (moho_abi::Error::NotPermitted as i64, 0, 0)
        });

        assert!(!empty.is_refused(), "an empty space is not a refusal");
        assert!(refused.is_refused());

        let empty_diag = shown(|o| empty.write_diagnostics(o));
        let refused_diag = shown(|o| refused.write_diagnostics(o));
        assert_ne!(empty_diag, refused_diag);
        assert!(empty_diag.contains("nothing mapped"), "{empty_diag}");
        assert!(refused_diag.contains("not looked at"), "{refused_diag}");

        assert_eq!(shown(|o| empty.write_report(o)), "");
        assert_eq!(shown(|o| refused.write_report(o)), "");
    }

    #[test]
    fn a_refusal_halfway_through_discards_the_partial_table() {
        let mut rows = [Row::default(); MAXIMUM_ROWS];
        let l = collect(&mut rows, &mut |cursor| match cursor {
            0 => (0x40_1000, 0x40_0000, moho_abi::address_space::MAP_CODE),
            _ => (moho_abi::Error::Gone as i64, 0, 0),
        });
        assert!(l.is_refused());
        assert_eq!(l.rows().len(), 1);
        assert_eq!(shown(|o| l.write_report(o)), "");
        assert!(shown(|o| l.write_diagnostics(o)).contains("destroyed"));
    }

    #[test]
    fn a_cursor_that_does_not_advance_ends_the_walk() {
        let mut rows = [Row::default(); MAXIMUM_ROWS];
        let l = collect(&mut rows, &mut |_| {
            (0x40_1000, 0x40_0000, moho_abi::address_space::MAP_READ_ONLY)
        });
        assert!(l.is_refused());
        assert!(shown(|o| l.write_diagnostics(o)).contains("did not advance"));
    }

    #[test]
    fn a_buffer_too_small_for_the_space_says_so_and_prints_nothing() {
        let mut rows = [Row::default(); 2];
        // Pages two apart, so no two merge and every page is a row. The space ends after 64 pages,
        // so a walk that never fills the buffer finishes and fails instead of running forever.
        let l = collect(&mut rows, &mut |cursor| {
            let virtual_address = cursor + PAGE;
            if virtual_address > 128 * PAGE {
                return (moho_abi::survey::DONE as i64, 0, 0);
            }
            (
                (virtual_address + PAGE) as i64,
                virtual_address,
                moho_abi::address_space::MAP_READ_WRITE,
            )
        });
        assert_eq!(l.rows().len(), 2);
        assert!(!l.is_complete());
        assert!(!l.is_refused(), "running out of room is not a refusal");
        assert!(shown(|o| l.write_diagnostics(o)).contains("more mapped"));
        assert_eq!(shown(|o| l.write_report(o)), "");
    }

    #[test]
    fn the_table_has_a_header_and_one_line_per_mapping() {
        let mut rows = [Row::default(); MAXIMUM_ROWS];
        let l = collect(
            &mut rows,
            &mut space(&[
                (0x0040_0000, moho_abi::address_space::MAP_CODE),
                (0x0050_0000, moho_abi::address_space::MAP_READ_WRITE),
            ]),
        );
        let out = shown(|o| l.write_report(o));
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 3, "header plus two rows: {out}");
        assert!(
            lines[0].contains("START") && lines[0].contains("END") && lines[0].contains("PERM")
        );
        assert_eq!(lines[1], "      0x400000        0x401000  r-x");
        assert_eq!(lines[2], "      0x500000        0x501000  rw-");
        assert_eq!(shown(|o| l.write_diagnostics(o)), "");
    }

    #[test]
    fn an_unknown_kind_is_shown_as_unknown() {
        assert_eq!(kind_name(99), "???");
        let mut rows = [Row::default(); MAXIMUM_ROWS];
        let l = collect(&mut rows, &mut space(&[(0x0040_0000, 99)]));
        assert!(shown(|o| l.write_report(o)).contains("???"));
    }

    #[test]
    fn every_refusal_names_what_is_not_held() {
        for code in [
            moho_abi::Error::NoSuchSlot as i64,
            moho_abi::Error::NotPermitted as i64,
            moho_abi::Error::WrongObject as i64,
            moho_abi::Error::Gone as i64,
            -99,
        ] {
            let m = refusal(code);
            assert!(!m.is_empty());
            assert!(
                m.chars().next().is_some_and(|c| c.is_lowercase()),
                "a refusal is a clause the program name prefixes: {m}",
            );
        }
    }

    /// A `va` at the very top of the user half prints in full and does not overflow the column.
    #[test]
    fn a_wide_va_prints_in_full() {
        let mut rows = [Row::default(); MAXIMUM_ROWS];
        let l = collect(
            &mut rows,
            &mut space(&[(
                0x0000_7fff_ffff_f000,
                moho_abi::address_space::MAP_READ_WRITE,
            )]),
        );
        let out = shown(|o| l.write_report(o));
        assert!(out.contains("0x7ffffffff000"), "{out}");
        assert!(out.contains("0x800000000000"), "{out}");
    }

    /// **Neighboring pages of one kind are one row**, and a change of kind or a hole starts the
    /// next (this crate's BUGS once said one row per page).
    #[test]
    fn neighbors_of_one_kind_are_one_row() {
        let mut rows = [Row::default(); MAXIMUM_ROWS];
        let l = collect(
            &mut rows,
            &mut space(&[
                (0x40_0000, moho_abi::address_space::MAP_CODE),
                (0x40_1000, moho_abi::address_space::MAP_CODE),
                (0x40_2000, moho_abi::address_space::MAP_READ_WRITE),
                (0x40_3000, moho_abi::address_space::MAP_READ_WRITE),
                (0x40_5000, moho_abi::address_space::MAP_READ_WRITE),
            ]),
        );
        assert_eq!(
            l.rows(),
            [
                Row {
                    va: 0x40_0000,
                    end: 0x40_2000,
                    kind: moho_abi::address_space::MAP_CODE
                },
                Row {
                    va: 0x40_2000,
                    end: 0x40_4000,
                    kind: moho_abi::address_space::MAP_READ_WRITE
                },
                Row {
                    va: 0x40_5000,
                    end: 0x40_6000,
                    kind: moho_abi::address_space::MAP_READ_WRITE
                },
            ]
        );
        assert!(l.is_complete());
    }

    /// A full buffer is not truncation while the next page still widens the last row.
    #[test]
    fn a_full_buffer_still_widens_its_last_row() {
        let mut rows = [Row::default(); 1];
        let l = collect(
            &mut rows,
            &mut space(&[
                (0x40_0000, moho_abi::address_space::MAP_CODE),
                (0x40_1000, moho_abi::address_space::MAP_CODE),
            ]),
        );
        assert!(l.is_complete());
        assert_eq!(l.rows()[0].end, 0x40_2000);
    }

    /// **A gap answer moves the cursor and adds no row**: the kernel read its budget before a page,
    /// and the walk resumes where it says.
    #[test]
    fn a_gap_answer_only_moves_the_cursor() {
        let mut rows = [Row::default(); MAXIMUM_ROWS];
        let l = collect(&mut rows, &mut |cursor| match cursor {
            0 => (0x20_0000, 0, UNMAPPED_GAP),
            0x20_0000 => (0x40_0000, 0x20_0000, UNMAPPED_GAP),
            0x40_0000 => (0x40_1000, 0x40_0000, moho_abi::address_space::MAP_CODE),
            _ => (moho_abi::survey::DONE as i64, 0, 0),
        });
        assert!(l.is_complete());
        assert_eq!(l.rows().len(), 1);
        assert_eq!(l.rows()[0].va, 0x40_0000);
    }

    /// **The cursor is an address, so a space that changes behind it is listed once, upward**: a
    /// page mapped below the cursor mid-walk is not reported, and none is reported twice (this
    /// crate's BUGS once said a resumed cursor could land on a recycled log slot).
    #[test]
    fn a_change_behind_the_cursor_neither_repeats_nor_rewinds() {
        let mut pages = vec![
            (0x40_0000, moho_abi::address_space::MAP_CODE),
            (0x60_0000, moho_abi::address_space::MAP_READ_WRITE),
        ];
        let mut rows = [Row::default(); MAXIMUM_ROWS];
        let l = collect(&mut rows, &mut |cursor| {
            let found = pages.iter().filter(|&&(va, _)| va >= cursor).min().copied();
            // Between calls the owner maps a page behind the cursor and unmaps the one listed.
            pages.retain(|&(va, _)| va >= cursor);
            pages.push((0x10_0000, moho_abi::address_space::MAP_READ_ONLY));
            match found {
                Some((va, kind)) => ((va + PAGE) as i64, va, kind),
                None => (moho_abi::survey::DONE as i64, 0, 0),
            }
        });
        assert!(l.is_complete());
        let starts: Vec<u64> = l.rows().iter().map(|r| r.va).collect();
        assert_eq!(starts, [0x40_0000, 0x60_0000]);
    }

    /// **A page below the cursor ends the walk as stalled**, whatever the reader is: the listing
    /// never goes back.
    #[test]
    fn a_page_below_the_cursor_stalls() {
        let mut rows = [Row::default(); MAXIMUM_ROWS];
        let l = collect(&mut rows, &mut |cursor| match cursor {
            0 => (0x40_1000, 0x40_0000, moho_abi::address_space::MAP_CODE),
            _ => (0x50_0000, 0x40_0000, moho_abi::address_space::MAP_CODE),
        });
        assert!(l.is_refused());
        assert_eq!(l.rows().len(), 1);
        assert!(shown(|o| l.write_diagnostics(o)).contains("did not advance"));
    }
}
