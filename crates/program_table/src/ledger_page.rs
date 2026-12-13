//! **Where the session ledger page is placed: its slots.** The page itself, its layout, version and
//! reader are `ledger_page_contract`'s; this module holds the spawn protocol's side, the slots a
//! program and a shell find it in.
//!
//! **Fork 9a, ruled D on 2026-12-13 (UTC)** (nifeos/nife#4824): the page is a read-only memory
//! capability that travels through nife's own spawn protocol, with no published `moho_abi` slot
//! number. A program holds it only if its spawner passes it, by a pass list and never a drop list,
//! as the `swish -c` ruling B of 2026-12-12 does for services. A shell holds its own session's page
//! at [`SHELL_SLOT`] (the boot shell) or `SHELL_CHILD_SLOTS.ledger` (an isolated child); a job finds
//! the page its shell passed at [`SLOT`].
//!
//! Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.

/// **Where a program finds the page's capability in its own table**, `READ` alone.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
pub const SLOT: u64 = 19;

// A program's table is built from `moho_abi::grant`'s named slots; the page must not land on one.
// The `std` layout's slots are checked in `tests`, because this crate does not link its contract.
const _: () = {
    use moho_abi::grant::{
        CATALOG_SLOT, DIAGNOSTICS_SLOT, DOMAIN_SLOT, ENTROPY_SLOT, INDEX_SOURCES_SLOT,
        INSTALLER_REPLY_SLOT, INSTALLER_SLOT, MACHINE_SLOT, NETWORK_SLOT,
        POWER_MANAGEMENT_CHIP_ROUTE_SLOT, REBOOT_SLOT, SHELL_CONFIGURATION_SLOT, SYNC_SLOT,
    };
    let taken = [
        CATALOG_SLOT,
        DIAGNOSTICS_SLOT,
        DOMAIN_SLOT,
        ENTROPY_SLOT,
        INDEX_SOURCES_SLOT,
        INSTALLER_REPLY_SLOT,
        INSTALLER_SLOT,
        MACHINE_SLOT,
        NETWORK_SLOT,
        POWER_MANAGEMENT_CHIP_ROUTE_SLOT,
        REBOOT_SLOT,
        SHELL_CONFIGURATION_SLOT,
        SYNC_SLOT,
    ];
    assert!(
        slot_is_free(&taken, SLOT),
        "the ledger page's slot is a grant slot"
    );
};

/// Whether `slot` is absent from `taken`.
const fn slot_is_free(taken: &[u64], slot: u64) -> bool {
    let mut i = 0;
    while i < taken.len() {
        if taken[i] == slot {
            return false;
        }
        i += 1;
    }
    true
}

/// **Where the boot shell holds its own session's page**, `READ | GRANT`, so it can delegate the
/// page to a job on its pass list and not write it. A named slot probed at `_start`, for
/// [`crate::spawn_protocol::RUN_UNVOUCHED_SLOT`]'s reasons.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
pub const SHELL_SLOT: u64 = 29;

const _: () = assert!(crate::spawn_protocol::SHELL_GPU_SLOT + 6 < SHELL_SLOT);
const _: () = assert!(SHELL_SLOT < crate::spawn_protocol::RUN_UNVOUCHED_SLOT);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_slot_check_refuses_a_list_that_holds_the_slot() {
        assert!(!slot_is_free(&[SLOT], SLOT));
        assert!(!slot_is_free(&[1, 2, SLOT], SLOT));
        assert!(slot_is_free(&[1, 2], SLOT));
    }

    #[test]
    fn the_slot_is_free_in_the_std_runtime_layout() {
        use std_runtime_contract as std_layout;
        let taken = [
            std_layout::FS_DIR_SLOT,
            std_layout::STDOUT_SLOT,
            std_layout::STACK_SLOT,
            std_layout::NET_MEMORY_REGION_SLOT,
            std_layout::MEMORY_REGION_SLOT,
            std_layout::CLOCK_SLOT,
            std_layout::ENTROPY_SLOT,
            std_layout::CONFIG_SLOT,
            std_layout::ARGS_SLOT,
            std_layout::PROCESS_SLOT,
            std_layout::THREAD_SLOT,
            std_layout::SPACE_SLOT,
            std_layout::STDIN_SLOT,
            std_layout::STDIN_STREAM_SLOT,
        ];
        assert!(!taken.contains(&SLOT));
        assert!(!std_layout::RESOLVER_SLOTS.contains(&SLOT));
        const { assert!(SLOT < std_layout::SLOTS) };
    }
}
