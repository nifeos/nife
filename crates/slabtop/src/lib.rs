//! **`slabtop`: where this session's memory went, by kind of kernel object** (milestone 126 (the `procps` package),
//! DECISIONS §225 (`free` sees the machine and your share)).
//!
//! This kernel has no slab (milestone 14 (kernel objects from untyped) removed its heap), so the
//! question upstream `slabtop` asks of slab caches is asked of a session: of the pages this prompt's
//! jobs have spent, how many went to threads, address spaces, rendezvous objects and plain frames.
//! The figures are the session's ledger page (`program_table::ledger_page`), which the spawn service
//! writes from `MemoryRegion::USAGE` on the session's budget, summed by the kernel over every job
//! region carved from it. The logic lives here so it runs on the host; `components/src/slabtop.rs`
//! reads the page and writes this.

//! # EXAMPLES
//! ```text
//! $ slabtop
//! session: 80 of 512 pages spent
//!    PAGES      KIB  SPENT ON
//!       60      240  frames
//!        4       16  threads
//!        4       16  address spaces
//!        2        8  rendezvous
//! ```

//! # BUGS
//!
//! - The counts say where pages went, not what is alive: a region's pages are spent until it is
//!   reclaimed, so a reaped job leaves nothing and a thread that died in a live job still counts.
//! - It does not refresh, for `vmstat`'s reason (milestone 106 (a wait that ends on either the interrupt or the deadline)).
//! - It counts `slabtop` itself, which is one of the jobs.
//! - The breakdown need not sum to the pages spent: a job region's unspent pages are spent from the
//!   budget's point of view and on nothing from the job's.
//!
//! Name: ratified 2026-09-27 (calef, #1360's table), though it was flagged harder than `free`'s:
//! the upstream name promises a kernel-wide cache view, and this is one budget's breakdown.

#![cfg_attr(not(test), no_std)]

use number_writer::write_right;
use program_table::ledger_page::Ledger;

/// **What `slabtop` says on its second stream when the session passed it no ledger page.**
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
pub const NO_PAGE_SENTENCE: &[u8] = b"slabtop: this process holds no session ledger page\n";

/// **What `slabtop` says on its second stream when the page it holds is not one it reads.**
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
pub const UNREADABLE_SENTENCE: &[u8] = b"slabtop: the session ledger page is unreadable\n";

/// The summary and the table, largest first. Ties keep the order above, so the output is
/// deterministic for a test and for a person comparing two runs.
pub fn write_report(s: &Ledger, out: &mut dyn FnMut(&[u8])) {
    out(b"session: ");
    write_right(s.charged_pages(), 0, out);
    out(b" of ");
    write_right(s.ceiling_pages(), 0, out);
    out(b" pages spent\n");
    out(b"   PAGES      KIB  SPENT ON\n");
    let mut rows: [(u64, &[u8]); 4] = [
        (s.frames(), b"frames"),
        (s.threads(), b"threads"),
        (s.address_spaces(), b"address spaces"),
        (s.rendezvous(), b"rendezvous"),
    ];
    // Stable, and four rows: an insertion sort says so more plainly than a dependency would.
    for i in 1..rows.len() {
        let mut j = i;
        while j > 0 && rows[j - 1].0 < rows[j].0 {
            rows.swap(j - 1, j);
            j -= 1;
        }
    }
    for (pages, what) in rows {
        write_right(pages, 8, out);
        write_right(pages * (moho_abi::layout::PAGE_BYTES / 1024), 9, out);
        out(b"  ");
        out(what);
        out(b"\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A ledger as the spawn service builds one: from `MemoryRegion::USAGE` answers.
    fn spending(
        (pages, committed): (u64, u64),
        (frames, threads, address_spaces, rendezvous): (u64, u64, u64, u64),
    ) -> Ledger {
        Ledger::from_usage(|record| {
            (match record {
                moho_abi::usage::SIZE_PAGES => pages,
                moho_abi::usage::COMMITTED => committed,
                moho_abi::usage::FRAMES => frames,
                moho_abi::usage::THREADS => threads,
                moho_abi::usage::ADDRESS_SPACES => address_spaces,
                moho_abi::usage::RENDEZVOUS => rendezvous,
                _ => 0,
            }) as i64
        })
        .unwrap()
    }

    fn shown(s: &Ledger) -> String {
        let mut v = Vec::new();
        write_report(s, &mut |b| v.extend_from_slice(b));
        String::from_utf8(v).unwrap()
    }

    #[test]
    fn the_two_refusals_are_these_exact_sentences() {
        assert_eq!(
            NO_PAGE_SENTENCE,
            b"slabtop: this process holds no session ledger page\n"
        );
        assert_eq!(
            UNREADABLE_SENTENCE,
            b"slabtop: the session ledger page is unreadable\n"
        );
    }

    #[test]
    fn the_table_is_ranked_largest_first_with_the_budget_above_it() {
        let s = spending((512, 80), (60, 4, 4, 2));
        assert_eq!(
            shown(&s),
            "session: 80 of 512 pages spent\n\
             \x20  PAGES      KIB  SPENT ON\n\
             \x20     60      240  frames\n\
             \x20      4       16  threads\n\
             \x20      4       16  address spaces\n\
             \x20      2        8  rendezvous\n"
        );
    }

    #[test]
    fn a_kind_with_nothing_spent_on_it_is_still_a_row() {
        let out = shown(&spending((0, 0), (0, 0, 0, 0)));
        assert!(out.contains("       0        0  rendezvous"), "{out}");
    }

    /// The ranking has to move rows, not only keep a table that arrived sorted: every one of the 24
    /// orders the four kinds can hold comes out largest first, each label with its own count.
    #[test]
    fn every_arrangement_of_four_counts_is_ranked_largest_first() {
        let values = [9u64, 7, 5, 3];
        let mut seen = 0;
        for a in 0..4 {
            for b in (0..4).filter(|b| *b != a) {
                for c in (0..4).filter(|c| *c != a && *c != b) {
                    let d = 6 - a - b - c;
                    let s = spending((512, 1), (values[a], values[b], values[c], values[d]));
                    let out = shown(&s);
                    let rows: Vec<(u64, String)> = out
                        .lines()
                        .skip(2)
                        .map(|l| {
                            let mut f = l.split_whitespace();
                            let pages = f.next().unwrap().parse().unwrap();
                            let _kibibytes = f.next().unwrap();
                            (pages, f.collect::<Vec<_>>().join(" "))
                        })
                        .collect();
                    let pages: Vec<u64> = rows.iter().map(|r| r.0).collect();
                    assert_eq!(pages, [9, 7, 5, 3], "{out}");
                    for (n, what) in &rows {
                        let owner = match what.as_str() {
                            "frames" => values[a],
                            "threads" => values[b],
                            "address spaces" => values[c],
                            "rendezvous" => values[d],
                            other => panic!("{other}"),
                        };
                        assert_eq!(*n, owner, "{what} kept its own count in {out}");
                    }
                    seen += 1;
                }
            }
        }
        assert_eq!(seen, 24);
    }

    /// Equal counts keep the order the table lists them in (frames, threads, address spaces,
    /// rendezvous), so two runs of the same budget print the same page.
    #[test]
    fn equal_counts_keep_their_listed_order() {
        let s = spending((8, 4), (1, 1, 1, 1));
        let out = shown(&s);
        let names: Vec<&str> = out.lines().skip(2).map(|l| l[19..].trim()).collect();
        assert_eq!(names, ["frames", "threads", "address spaces", "rendezvous"]);
    }
}
