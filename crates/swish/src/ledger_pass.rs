//! **Which programs a shell passes its session ledger page**: a built-in program on the pass list,
//! and a packaged program whose `INTERFACES` note declares the page (nifeos/nife#4873).
//!
//! Fork 9a, ruled D on 2026-12-13 (UTC) (nifeos/nife#4824), makes the page a pass and never a drop
//! list: a program is sent the page only if its spawner chooses to pass it. For a built-in program
//! the shell's list decides. For a program run from bytes, the bytes' own `INTERFACES` note decides
//! (nifeos/nife#4873): the declaration the loader already judges for its version also earns the
//! grant, so no list of package names has to be maintained and a packaged `free` or `slabtop`
//! appears where a caller looks.
//!
//! # BUGS
//!
//! - The built-in pass list is built in, so a built-in program cannot be added without a new build.
//!
//! Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.

use moho_abi::interfaces_note::Interfaces;
use program_table::Program;

/// **The built-in programs this shell passes its session ledger page**: `free` and `slabtop`,
/// which read it.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
pub const LEDGER_PAGE_PASS_LIST: [Program; 2] = [Program::Free, Program::Slabtop];

/// **Whether a spawn of the built-in `program` sends the ledger page**: the program is on
/// [`LEDGER_PAGE_PASS_LIST`] and this shell holds a page (`holds_page`).
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
#[must_use]
pub fn passes_ledger_page(program: Program, holds_page: bool) -> bool {
    holds_page && LEDGER_PAGE_PASS_LIST.contains(&program)
}

/// **Whether a program's `INTERFACES` list declares the session ledger page**: the list names
/// `ledger_page_contract::INTERFACE_ID`, at whatever version the loader judges separately.
///
/// Name: provisional, minted 2026-12-16 (UTC) by lane/4873-ledger-pages.
#[must_use]
pub fn declares_ledger_page(declared: &Interfaces<'_>) -> bool {
    declared
        .version_of(ledger_page_contract::INTERFACE_ID)
        .is_some()
}

/// **Whether a spawn of a program run from bytes sends the ledger page**: the bytes declare the
/// interface ([`declares_ledger_page`]) and this shell holds a page (`holds_page`).
///
/// Name: provisional, minted 2026-12-16 (UTC) by lane/4873-ledger-pages.
#[must_use]
pub fn image_is_passed_ledger_page(declares: bool, holds_page: bool) -> bool {
    declares && holds_page
}

#[cfg(test)]
mod tests {
    use moho_abi::interfaces_note::{DeclaredInterface, descriptor_size_bytes, encode_interfaces};

    use super::*;

    /// `moho_abi`, which every program declares.
    const SYSTEM_CALLS: DeclaredInterface = DeclaredInterface {
        id: moho_abi::INTERFACE_ID,
        version: moho_abi::VERSION,
    };

    /// Only `free` and `slabtop` are on the built-in list, only when the page is held, and no
    /// other program in the table.
    #[test]
    fn only_the_two_builtin_readers_are_passed_the_page_and_only_when_it_is_held() {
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

    /// **A packaged `free` is passed the page it declares.** The list is the one
    /// `components/src/free.rs` carries, which `helpers/interface_declarations_check.py` holds to
    /// the program's link graph; the page is passed only while the shell holds one.
    #[test]
    fn a_packaged_free_is_passed_the_page_it_declares() {
        let bytes: [u8; descriptor_size_bytes(4)] = encode_interfaces(&[
            SYSTEM_CALLS,
            DeclaredInterface {
                id: moho_abi::machine_statistics::INTERFACE_ID,
                version: moho_abi::machine_statistics::VERSION,
            },
            DeclaredInterface {
                id: moho_abi::byte_sink::INTERFACE_ID,
                version: moho_abi::byte_sink::VERSION,
            },
            DeclaredInterface {
                id: ledger_page_contract::INTERFACE_ID,
                version: ledger_page_contract::VERSION,
            },
        ]);
        let list = Interfaces::decode(&bytes).expect("the list the encoder wrote");
        assert!(declares_ledger_page(&list), "free declares the page");
        assert!(image_is_passed_ledger_page(
            declares_ledger_page(&list),
            true
        ));
        assert!(!image_is_passed_ledger_page(
            declares_ledger_page(&list),
            false
        ));
    }

    /// **A packaged `slabtop` is passed the page it declares**, and a session that holds none
    /// passes none whatever the bytes declare.
    #[test]
    fn a_packaged_second_reader_is_passed_the_page_it_declares() {
        let bytes: [u8; descriptor_size_bytes(3)] = encode_interfaces(&[
            SYSTEM_CALLS,
            DeclaredInterface {
                id: moho_abi::byte_sink::INTERFACE_ID,
                version: moho_abi::byte_sink::VERSION,
            },
            DeclaredInterface {
                id: ledger_page_contract::INTERFACE_ID,
                version: ledger_page_contract::VERSION,
            },
        ]);
        let list = Interfaces::decode(&bytes).expect("the list the encoder wrote");
        assert!(declares_ledger_page(&list), "slabtop declares the page");
        assert!(image_is_passed_ledger_page(
            declares_ledger_page(&list),
            true
        ));
        assert!(!image_is_passed_ledger_page(
            declares_ledger_page(&list),
            false
        ));
    }

    /// **A packaged program that declares no ledger page is passed none**, even when the shell
    /// holds one: the absence is a decision this rule makes, not something a caller has to notice.
    #[test]
    fn a_package_that_declares_no_ledger_page_is_passed_none() {
        let bytes: [u8; descriptor_size_bytes(2)] = encode_interfaces(&[
            SYSTEM_CALLS,
            DeclaredInterface {
                id: moho_abi::byte_sink::INTERFACE_ID,
                version: moho_abi::byte_sink::VERSION,
            },
        ]);
        let list = Interfaces::decode(&bytes).expect("the list the encoder wrote");
        assert!(!declares_ledger_page(&list));
        assert!(!image_is_passed_ledger_page(
            declares_ledger_page(&list),
            true
        ));
    }
}
