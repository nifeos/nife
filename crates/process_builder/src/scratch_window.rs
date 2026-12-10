//! **The scratch window**: where a builder maps each page it fills for a child, and the pages it
//! gives up once the child holds them.
//!
//! Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.

use user_mode_runtime::invoke;

/// Name: provisional, minted 2026-10-29 (UTC) by lane `milestone/607-item-3-contracts-drop-the-runtime`; it moved here from
/// `supervision_contract` with the split, and calef names it.
/// The page size the loader maps in.
pub const PAGE: u64 = 4096;

/// [`PAGE`] as the page size `static_elf` rounds segments to.
///
/// Name: provisional, minted 2026-11-16 (UTC) by milestone/1088-static-elf-outside-review-fixes.
pub const PAGE_BYTES: static_elf::PageBytes = static_elf::PageBytes::new(PAGE).unwrap();

/// **The builder's scratch window**: where a builder maps each frame it fills for a child, and each
/// frame of somebody else's it reads (the image request of DECISIONS §219 (how the shell names an
/// installed program to the spawner)). 128 MiB, 32,768 pages, from 4 GiB: above every band of the
/// map's first 2 GiB, so it reaches no window a program is promised there (the argv page among
/// them), and wide enough for the views of an image at the progenitor's build ceiling (the
/// image-bound ruling of 2026-12-09 UTC).
///
/// [`map_scratch`] wraps around it, since destroying a child's region revokes the builder's
/// mappings of it (milestone 604 (provisional), DECISIONS §13 (frame revocation)). The progenitor
/// checks its size against its own budgets at compile time. See `nifeos/record:notes/progenitor-and-loading.md`.
///
/// Name: provisional (milestone 604, 2026-09-26).
pub const SCRATCH_WINDOW: moho_abi::layout::Window =
    SCRATCH_BAND.window(SCRATCH_BAND.start(), SCRATCH_WINDOW_BYTES);

/// The band [`SCRATCH_WINDOW`] fills: a builder's own, which `moho_abi::layout` assigns nothing in.
const SCRATCH_BAND: moho_abi::layout::Band = moho_abi::layout::Band::new(
    memory_address_kinds::VirtualCpuAddress::new(4 << 30),
    memory_address_kinds::VirtualCpuAddress::new((4 << 30) + SCRATCH_WINDOW_BYTES),
);

/// [`SCRATCH_WINDOW`]'s width: 128 MiB.
const SCRATCH_WINDOW_BYTES: u64 = 128 << 20;

// Above everything `moho_abi::layout` assigns in a program's first 2 GiB, and apart from the
// windows it reserves elsewhere.
const _: () = assert!(
    SCRATCH_BAND.start().get() >= moho_abi::layout::CODE_MODEL_CEILING_VIRTUAL_ADDRESS.get()
);
const _: () = moho_abi::layout::assert_disjoint(&[
    moho_abi::layout::RESERVED_WINDOWS[0],
    moho_abi::layout::RESERVED_WINDOWS[1],
    moho_abi::layout::RESERVED_WINDOWS[2],
    SCRATCH_WINDOW,
]);

/// Name: provisional, minted 2026-10-29 (UTC) by lane `milestone/607-item-3-contracts-drop-the-runtime`; it moved here from
/// `supervision_contract` with the split, and calef names it.
/// [`SCRATCH_WINDOW`] in pages. Name: provisional (milestone 604).
pub const SCRATCH_WINDOW_PAGES: u64 = SCRATCH_WINDOW_BYTES / PAGE;

/// Name: provisional, minted 2026-10-29 (UTC) by lane `milestone/607-item-3-contracts-drop-the-runtime`; it moved here from
/// `supervision_contract` with the split, and calef names it.
/// **The most last-level page tables [`SCRATCH_WINDOW`] can cost a builder**: one per 512 pages,
/// which is a 4 KiB table of 8-byte entries on all three architectures. A builder pays them out of
/// the budget it passes as `own_ut`, once, as the cursor first reaches each 2 MiB; after the first
/// lap every table already exists. Above them is one table for the gigabyte the window sits in,
/// which nothing else a builder maps shares, and the levels above that are shared with the rest of
/// its map. Name: provisional (milestone 604).
pub const SCRATCH_TABLE_PAGES: u64 = SCRATCH_WINDOW_PAGES / 512;

const _: () = assert!(
    SCRATCH_WINDOW.start().is_multiple_of(512 * PAGE)
        && SCRATCH_WINDOW.end().is_multiple_of(512 * PAGE)
);

/// The next page [`map_scratch`] tries. Starts at the window's base and wraps.
static SCRATCH_NEXT: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(SCRATCH_WINDOW.start().get());

/// **Map `frame` at the next free page of [`SCRATCH_WINDOW`]**, with page tables from `own_ut`,
/// read/write if `writable`; `Err` after a full lap. See `nifeos/record:notes/progenitor-and-loading.md`.
///
/// # BUGS
/// - One thread per builder: the cursor takes no lock, so two building threads waste a probe.
/// - `BadPointer` means "taken" only because every address tried is a valid window page.
/// - Without [`give_up_scratch_through`] (§249 (a running address space stays nameable)), live
///   children's pages stay mapped read/write in the builder.
/// - The progenitor's use is computed, not measured (milestone 604's block has the arithmetic).
///
/// Name: provisional (milestone 604). It replaces `scratch_pages`, which handed out a contiguous
/// run that was never reused.
pub fn map_scratch(frame: u64, writable: bool, own_ut: u64) -> Result<u64, ()> {
    use core::sync::atomic::Ordering::Relaxed;
    let mut va = SCRATCH_NEXT.load(Relaxed);
    for _ in 0..SCRATCH_WINDOW_PAGES {
        let next = if va + PAGE >= SCRATCH_WINDOW.end().get() {
            SCRATCH_WINDOW.start().get()
        } else {
            va + PAGE
        };
        // SAFETY: `invoke` is the system call; the kernel validates the capability, the rights and the
        // address, and maps nothing on any refusal.
        let r = unsafe {
            invoke(
                frame,
                moho_abi::page_frame::MAP,
                va,
                if writable {
                    moho_abi::address_space::MAP_READ_WRITE
                } else {
                    moho_abi::address_space::MAP_READ_ONLY
                },
                own_ut,
            )
        };
        if r == 0 {
            SCRATCH_NEXT.store(next, Relaxed);
            return Ok(va);
        }
        if r != moho_abi::Error::BadPointer as i64 {
            SCRATCH_NEXT.store(va, Relaxed);
            return Err(());
        }
        va = next;
    }
    SCRATCH_NEXT.store(va, Relaxed);
    Err(())
}

/// **The builder's own address space**, or [`NO_OWN_SPACE`] when it was never named (§249 (a running
/// address space stays nameable); milestone 95 (an unmap primitive)). Set once, by
/// [`give_up_scratch_through`], and read by [`give_up_own_page`].
static OWN_SPACE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(NO_OWN_SPACE);

/// [`OWN_SPACE`]'s "never named". `u64::MAX` is no capability slot.
const NO_OWN_SPACE: u64 = u64::MAX;

/// **Name the slot holding a `WRITE` capability to this builder's own address space**, so the
/// scratch window is given back page by page rather than held for the life of the child (milestone
/// 95 (an unmap primitive), DECISIONS §162 (whether a holder can give up a mapping), §249 (a running
/// address space stays nameable)).
///
/// The progenitor is the one caller: the kernel grants it a capability to its own space at slot 28
/// on every boot. A builder that never calls this keeps today's behaviour, which is a scratch page
/// that stays mapped until the child's region is destroyed and revokes it (DECISIONS §13).
///
/// Name: provisional (milestone 95's §249 lane, 2026-10-05 UTC).
pub fn give_up_scratch_through(own_space: u64) {
    OWN_SPACE.store(own_space, core::sync::atomic::Ordering::Relaxed);
}

/// **Give up one page this process mapped for itself**: `AddressSpace::UNMAP` of `va` in its own
/// space, through the capability [`give_up_scratch_through`] named: a filled scratch page, or
/// another window a builder opened onto memory it hands on (the progenitor's view of the shell's
/// output page, and of two devices' DMA pages). `true` if the page is gone, `false` if no
/// capability was named or the kernel refused; a scratch page is then taken back when the child's
/// region is.
///
/// Afterward a write to `va` faults (milestone 95's negative control, `system_tests`'
/// `running_space_tests`), and [`map_scratch`]'s probe finds the address free.
///
/// Name: provisional (milestone 95's §249 lane, 2026-10-05 UTC).
pub fn give_up_own_page(va: u64) -> bool {
    let own = OWN_SPACE.load(core::sync::atomic::Ordering::Relaxed);
    if own == NO_OWN_SPACE {
        return false;
    }
    // The kernel validates the capability, the right and the address, and changes nothing on a
    // refusal. The caller is done with every byte at `va`.
    user_mode_runtime::address_space_remove_page(own, va) == 0
}
