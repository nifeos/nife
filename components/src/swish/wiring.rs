//! **What this shell was given, and where**: its capability slots, the authorities it probes for
//! at `_start`, the clock slot it is told, its budget, the windows it maps and the proof that
//! they are disjoint, and the delegations that hand a capability on to the progenitor.
//!
//! # BUGS
//!
//! - **The ledger page's pass list is built in** ([`swish::LEDGER_PAGE_PASS_LIST`]), so a package's
//!   program cannot be added to it without a new build.
//!
//! Name: provisional (lane maintainer/split-parents-to-zero, 2026-10-13 UTC).

use super::*;

// Capability slots.
pub(super) const TERM: u64 = 0; // CALL requests on the terminal

pub(super) const SPAWN: u64 = 1; // SEND a spawn request to the progenitor

pub(super) const RESULT: u64 = 2; // RECEIVE a spawned program's answer

pub(super) const BUDGET: u64 = 3; // our own untyped; SPLIT a grant off it for `--mem`

/// **The budget the progenitor granted us at boot**, in pages: half the memory free when this shell
/// was built, and never less than [`spawn_protocol::SHELL_BUDGET_PAGES`]. `caps` prints the
/// initial grant, read back from the region.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/spawn-image-ceiling.
pub(super) fn shell_budget_pages() -> u64 {
    match user_mode_runtime::memory_region_usage(BUDGET, moho_abi::usage::SIZE_PAGES) {
        pages if pages > 0 => pages as u64,
        _ => spawn_protocol::SHELL_BUDGET_PAGES,
    }
}

/// **The slot holding the clock page**, or [`NO_CLOCK`] when this wiring granted none. Told to us in
/// `x2` at [`_start`](crate::entry::_start) rather than fixed, because the clock is granted after the filesystem pair and a
/// boot with no disk attached has one fewer capability under it. Told, not probed: a wrong slot
/// would map some other object as the clock (nifeos/record:notes/pipes/the-shell-side.md, "The shell's slots").
pub(super) static CLOCK_SLOT: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(NO_CLOCK);

/// **Whether this session holds the run-unvouched capability** (DECISIONS §219 gate D2), at
/// [`spawn_protocol::RUN_UNVOUCHED_SLOT`], `WRITE` only.
///
/// Probed once, at [`_start`](crate::entry::_start), before this shell allocates anything, so the
/// slot holds only what its builder placed. Holding it lets an image request ([`run_image`]) run a
/// digest miss with only what the line granted; it carries no `GRANT`. See
/// nifeos/record:notes/pipes/the-shell-side.md, "The shell's slots".
pub(super) static HOLDS_RUN_UNVOUCHED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

// `grant_plan` states the slot without depending on `moho_abi`; the relation is held by each reader.
const _: () =
    assert!(spawn_protocol::RUN_UNVOUCHED_SLOT == moho_abi::fault::FAULT_RENDEZVOUS_SLOT - 1);

/// **Whether this shell holds a read-only view of the inert-configuration page**
/// ([`moho_abi::grant::SHELL_CONFIGURATION_SLOT`], mapped at [`moho_abi::grant::SHELL_CONFIGURATION_VIRTUAL_ADDRESS`]; milestone 47
/// (navigation and naming), DECISIONS §111 (inert configuration is a validated page)). Only the
/// progenitor places it, and it maps the page in the same build, so a capability in the slot at
/// `_start` means the page is there to read. Probed once at `_start` for [`HOLDS_RUN_UNVOUCHED`]'s
/// reason. `caps` reads it to print the values a child declaring `config` will read; nothing else
/// in this shell looks at it.
pub(super) static HOLDS_CONFIG: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// **Whether this shell holds a second mounted tree** ([`spawn_protocol::MOUNTED_TREE_SLOT`],
/// milestone 834 (ioping on nife and Linux)): the disk tree, which the progenitor places in the boot shell on a machine with
/// an NVMe disk. Probed once at `_start` for [`HOLDS_RUN_UNVOUCHED`]'s reason; `interactive`
/// mounts it at [`spawn_protocol::MOUNTED_TREE_NAME`].
pub(super) static HOLDS_MOUNTED_TREE: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

const _: () = assert!(spawn_protocol::MOUNTED_TREE_SLOT < moho_abi::fault::FAULT_RENDEZVOUS_SLOT);

/// **Whether this shell holds a notification bound to its own thread**
/// ([`spawn_protocol::SHELL_WAKE_SLOT`], nifeos/nife#4774): the progenitor places one in the boot
/// shell, and the wait for an isolated child arms a timer on it so that wait can see `^C`. Probed
/// once at `_start` for [`HOLDS_RUN_UNVOUCHED`]'s reason.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/swish-c-interrupt.
pub(super) static HOLDS_WAKE: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

const _: () = assert!(spawn_protocol::SHELL_WAKE_SLOT < moho_abi::fault::FAULT_RENDEZVOUS_SLOT);

// The named slot sits under the run-unvouched one and so under the kernel's fault slot.
const _: () =
    assert!(moho_abi::grant::SHELL_CONFIGURATION_SLOT < spawn_protocol::RUN_UNVOUCHED_SLOT);

/// **Whether this session holds the machine statistics page** (milestone 126 (the `procps`
/// package), DECISIONS §225 (`free` sees the machine and your share)), at
/// [`spawn_protocol::MACHINE_PAGE_SLOT`], `READ | GRANT`. Probed once at [`_start`](crate::entry::_start), for
/// [`HOLDS_RUN_UNVOUCHED`]'s reason.
///
/// Holding it changes one thing: a program whose manifest declares `machine_statistics` is sent the page with
/// its spawn request ([`machine_wiring`]), so it can see how the machine is doing. A session the
/// owner withheld it from cannot pass on what it does not hold, and `free` then says so.
pub(super) static HOLDS_MACHINE_PAGE: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// Whether a spawn of `e` sends the machine statistics page: the program declared it and this
/// session holds it.
pub(super) fn machine_wiring(e: &Endowment) -> bool {
    e.manifest.machine_statistics && HOLDS_MACHINE_PAGE.load(core::sync::atomic::Ordering::Relaxed)
}

/// **Send the machine statistics page, the last delegated capability of a request that set
/// `machine_statistics`** (`spawn_protocol::MACHINE_BIT`). We keep our own copy.
pub(super) fn delegate_machine_page(wired: bool) {
    if wired {
        delegate(
            spawn_protocol::MACHINE_PAGE_SLOT,
            moho_abi::rights::READ | moho_abi::rights::GRANT,
        );
    }
}

/// **The slot that holds this session's ledger page**, or [`NO_LEDGER_PAGE`] when it holds none
/// (nifeos/nife#4824, fork 9a, ruled D on 2026-12-13 (UTC)): [`spawn_protocol::ledger_page::SHELL_SLOT`]
/// in the boot shell, `SHELL_CHILD_SLOTS.ledger` in an isolated child, `READ | GRANT` in either. Probed
/// once at [`_start`](crate::entry::_start), for [`HOLDS_RUN_UNVOUCHED`]'s reason, once the role
/// word says which table this is. A slot, rather than a flag, because the two tables differ.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
pub(super) static HOLDS_LEDGER_PAGE: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(NO_LEDGER_PAGE);

/// The [`HOLDS_LEDGER_PAGE`] value meaning "no page": slot 0 is the terminal in every wiring, so no
/// ledger page can legitimately be there.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
pub(super) const NO_LEDGER_PAGE: u64 = 0;

/// Whether a spawn of `e` sends the ledger page: the program is on the pass list
/// ([`swish::LEDGER_PAGE_PASS_LIST`]) and this session holds a page. Whether the program's manifest
/// asks makes no difference: the shell passes, and the spawn service places only what was passed.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
pub(super) fn passes_ledger_page(program: Program) -> bool {
    swish::passes_ledger_page(
        program,
        HOLDS_LEDGER_PAGE.load(core::sync::atomic::Ordering::Relaxed) != NO_LEDGER_PAGE,
    )
}

/// **Send the session ledger page, the last delegated capability of a request that set
/// `ledger`** (`spawn_protocol::LEDGER_BIT`), after the machine page. We keep our own copy.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
pub(super) fn delegate_ledger_page(wired: bool) {
    if wired {
        delegate(
            HOLDS_LEDGER_PAGE.load(core::sync::atomic::Ordering::Relaxed),
            moho_abi::rights::READ | moho_abi::rights::GRANT,
        );
    }
}

/// The `x2` value meaning "this shell was granted no clock". Zero rather than a sentinel, because
/// slot 0 is the terminal in every wiring, so no clock can ever legitimately be there.
pub(super) const NO_CLOCK: u64 = 0;

/// **What this shell holds, which is what decides whether a named file can be backed.**
///
/// A per-file grant and a redirection both narrow a directory capability, so a shell granted one
/// (slot [`DIR_TERMINAL`]) can back `>` and `<`, and a shell granted none refuses them. See
/// nifeos/record:notes/pipes/the-shell-side.md, "The shell's slots".
pub(super) fn holdings(nav: &Nav) -> grant_plan::ShellHoldings {
    nav.holds
}

/// Carve `pages` off our own untyped budget (slot 3) into a delegatable child untyped. `None` when
/// the budget is exhausted.
pub(super) fn memory_region_split(pages: u64) -> Option<u64> {
    let r = split_memory_region(BUDGET, pages);
    if r < 0 { None } else { Some(r as u64) }
}

pub(super) const PAGE: u64 = 4096;

/// Where the wiring maps this shell's clock page read-only: `crates/system_initializer`'s
/// `SH_CLOCK_VA`, which must match. Nothing here reads through it by address; it is named so that
/// [`JOBFRAME_WINDOWS`] can be proven clear of it.
pub(super) const SH_CLOCK_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_00d0_0000,
    ))
    .start()
    .get();

// Every fixed window this shell maps, and the job frames' range, are disjoint. A window added to
// the shell belongs in this list.
const _: () = {
    let fixed: [(u64, u64); 6] = [
        (OUT_VA, PAGE),
        (LINE_VA, PAGE),
        (FS_VA, moho_abi::file_system::PAGE_BYTES as u64),
        (SH_CLOCK_VA, PAGE),
        (
            moho_abi::grant::SHELL_CONFIGURATION_VIRTUAL_ADDRESS.get(),
            PAGE,
        ),
        // The argv and name-set pages, and the image window above them (DECISIONS §219 option D).
        (IMAGE_WINDOW, IMAGE_WINDOW_END - IMAGE_WINDOW),
    ];
    let mut i = 0;
    while i < fixed.len() {
        let (va, len) = fixed[i];
        assert!(
            va + len <= JOBFRAME_WINDOWS.start || va >= JOBFRAME_WINDOWS.end,
            "a supervised job's frame window overlaps one of the shell's fixed windows"
        );
        i += 1;
    }
    assert!(moho_abi::layout::PAIR_PAGES.contains_range(
        memory_address_kinds::VirtualCpuAddress::new(JOBFRAME_WINDOWS.start),
        memory_address_kinds::VirtualCpuAddress::new(JOBFRAME_WINDOWS.end)
    ));
    assert!(moho_abi::layout::PAIR_PAGES.contains_range(
        memory_address_kinds::VirtualCpuAddress::new(IMAGE_WINDOW),
        memory_address_kinds::VirtualCpuAddress::new(IMAGE_WINDOW_END)
    ));
};

/// Delegate the capability in `slot` to the progenitor over the spawn rendezvous, narrowed to WRITE|GRANT (the progenitor
/// builds from an untyped or maps a frame, and narrows further from there). We keep our own copy.
pub(super) fn send_capability(slot: u64) {
    delegate(slot, moho_abi::rights::WRITE | moho_abi::rights::GRANT);
}

/// **Delegate one capability to the progenitor, with exactly the rights it should travel with.**
///
/// `GRANT` has to be in `rights` for the send to be legal. The rest is load-bearing: a pipe's write
/// end goes as `WRITE|GRANT` and its read end as `READ|GRANT`, so the child on the right of a `|`
/// cannot write back up its own input, by the narrowing rather than by convention.
pub(super) fn delegate(slot: u64, rights: u64) {
    user_mode_runtime::send_capability(SPAWN, slot, rights, spawn_protocol::CAPABILITY_TAG);
}
