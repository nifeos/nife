//! **Which programs a shell passes its session ledger page** (nifeos/nife#4824, fork 9a, ruled D on
//! 2026-12-13 (UTC)): a pass list, never a drop list, as the `swish -c` ruling B of 2026-12-12 has it
//! for services. A program is sent the page only if it is on the list and the shell holds a page to
//! send; no manifest asks for it.
//!
//! # BUGS
//!
//! - The pass list is built in, so a package's program cannot be added without a new build.
//!
//! Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.

use program_table::Program;

/// **The programs this shell passes its session ledger page**: `free` and `slabtop`, which read it.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
pub const LEDGER_PAGE_PASS_LIST: [Program; 2] = [Program::Free, Program::Slabtop];

/// **Whether a spawn of `program` sends the ledger page**: the program is on
/// [`LEDGER_PAGE_PASS_LIST`] and this shell holds a page (`holds_page`).
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
#[must_use]
pub fn passes_ledger_page(program: Program, holds_page: bool) -> bool {
    holds_page && LEDGER_PAGE_PASS_LIST.contains(&program)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only `free` and `slabtop`, only when the page is held, and no other program in the table.
    #[test]
    fn only_the_two_readers_are_passed_the_page_and_only_when_it_is_held() {
        let mut passed = 0;
        for id in 0..program_table::PROGRAM_COUNT as u64 {
            let Some(program) = Program::from_id(id) else {
                continue;
            };
            assert!(!passes_ledger_page(program, false), "{}", program.name());
            let wants = matches!(program, Program::Free | Program::Slabtop);
            assert_eq!(
                passes_ledger_page(program, true),
                wants,
                "{}",
                program.name()
            );
            passed += usize::from(wants);
        }
        assert_eq!(passed, 2);
    }
}
