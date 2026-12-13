//! **`free`: the machine's memory, and this prompt's share of it** (milestone 126 (the `procps` package), DECISIONS §225
//! (`free` sees the machine and your share)).
//!
//! The program's logic, lifted out so it runs on the host; `components/src/free.rs` is the two
//! reads and the two sinks. `Mem:` is the machine, from the machine statistics page
//! (`crates/machine_statistics_contract`), which the owner can withhold. `Yours:` is this session's
//! ledger page (`program_table::ledger_page`), which the spawn service writes from the session's
//! budget and the shell passes on: the limit that binds a program started here. Why both:
//! `nifeos/record:notes/process-view/the-machine-and-your-share.md`.

//! # EXAMPLES
//!
//! ```text
//! $ free
//!               total        used        free
//! Mem:         131072       20480      110592
//! Yours:         2048         320        1728
//! ```
//!
//! Figures are KiB. Without the machine page `Yours:` prints alone, and the second stream says why.

//! # BUGS
//!
//! - No `shared`, `buff/cache` or `available` columns: there is no page cache to report.
//! - No `Swap:` line: nife refuses paging out (calef, 2026-09-26, #1356), and a zero would say swap
//!   exists and is empty.
//! - `Yours:` counts `free` itself, the way `ps` lists itself.
//! - The two lines are read at slightly different moments, and neither is a snapshot of the other.
//! - **`Yours:` is as fresh as the spawn that started `free`**: the spawn service writes the page
//!   before it builds the job, so pages spent since then are not in it.
//! - **`Mem:`'s free column is the kernel's frame allocator, which the boot empties into the
//!   progenitor's root region** but for the kernel's reserve (ruled 2026-12-12 UTC: user space is
//!   not limited to a fixed share of memory). So it reads near that reserve on every machine, and
//!   the memory user space holds unspent, in the remainder pool, shows as used.
//!
//! Name: ratified 2026-09-27 (calef, #1360's table): upstream `procps`'s name for the
//! program a reader types to ask this.

#![cfg_attr(not(test), no_std)]

use machine_statistics_contract::Snapshot;
use number_writer::write_right;
use program_table::ledger_page::Ledger;

/// Why there is no `Mem:` line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MachineRefusal {
    /// No capability at the slot: the owner withheld it.
    Withheld,
    /// A capability, and a page without the magic.
    Unrecognized,
}

/// What the machine read found: the page, or why not.
pub type Machine<'a> = Result<&'a Snapshot, MachineRefusal>;

/// Why there is no `Yours:` line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShareRefusal {
    /// No session ledger page was passed.
    NotHeld,
    /// A page, and not one this program reads: a wrong magic or version.
    Unreadable,
}

/// **The complaints, for the second stream**, one line each. Written before the report, under
/// DECISIONS §67 (a program's second stream is a declaration)'s order.
pub fn write_diagnostics(
    machine: Machine<'_>,
    ledger: Result<Ledger, ShareRefusal>,
    out: &mut dyn FnMut(&[u8]),
) {
    match machine {
        Ok(_) => {}
        Err(MachineRefusal::Withheld) => {
            out(b"free: the machine's owner has not granted the machine statistics page\n");
        }
        Err(MachineRefusal::Unrecognized) => {
            out(b"free: the machine statistics page is not one this program recognizes\n");
        }
    }
    match ledger {
        Ok(_) => {}
        Err(ShareRefusal::NotHeld) => out(b"free: this process holds no session ledger page\n"),
        Err(ShareRefusal::Unreadable) => out(b"free: the session ledger page is unreadable\n"),
    }
}

/// **The table**: a header and whichever of the two lines could be read. Nothing at all when
/// neither could, so `free > out.txt` on a machine that shows it nothing is an empty file rather
/// than a header over no rows.
pub fn write_report(
    machine: Machine<'_>,
    ledger: Result<Ledger, ShareRefusal>,
    out: &mut dyn FnMut(&[u8]),
) {
    let seen = machine.ok();
    if seen.is_none() && ledger.is_err() {
        return;
    }
    out(b"              total        used        free\n");
    if let Some(s) = seen {
        let total = s.total_bytes() / 1024;
        let free = s.free_capacity_bytes() / 1024;
        row(b"Mem:  ", total, total.saturating_sub(free), free, out);
    }
    if let Ok(session) = ledger {
        let kibibytes = moho_abi::layout::PAGE_BYTES / 1024;
        let total = session.ceiling_pages() * kibibytes;
        let used = session.charged_pages().min(session.ceiling_pages()) * kibibytes;
        row(b"Yours:", total, used, total - used, out);
    }
}

fn row(label: &[u8], total: u64, used: u64, free: u64, out: &mut dyn FnMut(&[u8])) {
    out(label);
    for v in [total, used, free] {
        write_right(v, 12, out);
    }
    out(b"\n");
}

#[cfg(test)]
mod tests {
    use machine_statistics_contract::{PAGE_WORDS, build_header, word};

    use super::*;

    fn machine(total: u64, free: u64) -> Snapshot {
        let mut w = [0u64; PAGE_WORDS];
        w[..word::LINE_WORDS].copy_from_slice(&build_header(4096, 100));
        w[word::header::TOTAL_FRAMES] = total;
        w[word::header::FREE_FRAMES] = free;
        Snapshot::from_words(&w).unwrap()
    }

    /// A session ledger page with `pages` held and `committed` spent, built the way the spawn
    /// service builds it: from `MemoryRegion::USAGE` answers.
    fn session(pages: u64, committed: u64) -> Ledger {
        Ledger::from_usage(|record| match record {
            moho_abi::usage::SIZE_PAGES => pages as i64,
            moho_abi::usage::COMMITTED => committed as i64,
            _ => 0,
        })
        .unwrap()
    }

    fn shown(m: Machine<'_>, s: Result<Ledger, ShareRefusal>) -> (String, String) {
        let (mut out, mut diag) = (Vec::new(), Vec::new());
        write_diagnostics(m, s, &mut |b| diag.extend_from_slice(b));
        write_report(m, s, &mut |b| out.extend_from_slice(b));
        (
            String::from_utf8(out).unwrap(),
            String::from_utf8(diag).unwrap(),
        )
    }

    #[test]
    fn both_lines_read_as_upstream_free_does_plus_yours() {
        let (out, diag) = shown(Ok(&machine(32768, 27648)), Ok(session(512, 80)));
        assert_eq!(
            out,
            "              total        used        free\n\
             Mem:        131072       20480      110592\n\
             Yours:        2048         320        1728\n"
        );
        assert_eq!(diag, "");
    }

    /// §225's switch, seen from the reader: a withheld page is said, never printed as zeroes.
    #[test]
    fn a_withheld_machine_page_is_a_sentence_and_not_a_machine_of_zero_bytes() {
        let (out, diag) = shown(Err(MachineRefusal::Withheld), Ok(session(512, 80)));
        assert!(!out.contains("Mem:"), "{out}");
        assert!(out.contains("Yours:"), "{out}");
        assert!(diag.contains("owner has not granted"), "{diag}");
    }

    #[test]
    fn nothing_readable_prints_no_table_at_all() {
        let (out, diag) = shown(
            Err(MachineRefusal::Unrecognized),
            Err(ShareRefusal::Unreadable),
        );
        assert_eq!(out, "");
        assert!(diag.contains("not one this program recognizes"), "{diag}");
        assert!(
            diag.contains("free: the session ledger page is unreadable\n"),
            "{diag}"
        );
    }

    #[test]
    fn a_budget_reporting_more_spent_than_held_does_not_underflow() {
        let (out, _) = shown(Err(MachineRefusal::Withheld), Ok(session(4, 9)));
        assert!(
            out.contains("Yours:          16          16           0"),
            "{out}"
        );
    }

    #[test]
    fn a_session_without_the_page_says_so_in_exactly_one_sentence() {
        let (out, diag) = shown(Err(MachineRefusal::Withheld), Err(ShareRefusal::NotHeld));
        assert_eq!(out, "");
        assert!(
            diag.ends_with("free: this process holds no session ledger page\n"),
            "{diag}"
        );
    }
}
