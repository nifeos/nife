//! **The `AddressSpace` methods**: map into, unmap, the address wait pair and the listing, with the run
//! arithmetic `PageFrame::MAP` shares. See nifeos/record:notes/system-call-boundary.md.
//!
//! Name: provisional (lane maintainer/near-ceiling-splits, 2026-10-12 UTC), for the module and the
//! file.

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};

use super::*;
use crate::arch::mmu;

/// Decode an `AddressSpace` method on the space `name` and run it, out of line like every method
/// off the IPC round trip (nifeos/record:notes/system-call-boundary.md).
#[inline(never)]
pub(super) fn address_space_invoke(
    frame: &mut TrapFrame,
    capability: crate::capability_object::Capability,
    name: u64,
    method: u64,
    [a0, a1, a2]: [u64; 3],
) -> Result<i64, Error> {
    match method {
        // `(virtual_address, mode, frame_slot)`, in `moho_abi`'s word order.
        moho_abi::address_space::MAP_INTO => {
            address_space_layout_into(capability, name, VirtualCpuAddress::new(a0), a1, a2)
        }
        // `ENUMERATE`, not `WRITE`: seeing a space is not shaping it (DECISIONS §114 (`pmap`
        // gets its listing: `ENUMERATE` extends to the address-space object)).
        moho_abi::address_space::LIST => {
            if !capability.rights().allows(Rights::ENUMERATE) {
                return Err(Error::NotPermitted);
            }
            address_space_list(frame, name, VirtualCpuAddress::new(a0))
        }
        // `WRITE`, the right `MAP_INTO` takes: shaping a space is one right in both directions.
        moho_abi::address_space::UNMAP => {
            if !capability.rights().allows(Rights::WRITE) {
                return Err(Error::NotPermitted);
            }
            address_space_unmap(name, VirtualCpuAddress::new(a0))
        }
        // §269 (how threads share a process) fork 2.
        moho_abi::address_space::ADDRESS_WAIT | moho_abi::address_space::ADDRESS_WAKE => {
            address_space_address_wait(
                capability.rights(),
                name,
                method,
                VirtualCpuAddress::new(a0),
                a1,
                a2,
            )
        }
        _ => Err(Error::WrongObject),
    }
}

/// `AddressSpace::MAP_INTO`: map the frame in slot `frame_slot` at `va` in the space `name`, shaped
/// by `mode` (`MAP_READ_ONLY`, `MAP_READ_WRITE` or `MAP_CODE`, which the dispatcher has already
/// checked) under the frame rule, and for a `DeviceFrame` as [`device_flags`] says. Either maps its
/// whole run, one page per page the capability names, at `a0` onward. The other half of
/// [`page_frame_map`].
///
/// Needs `WRITE` on the space and the shape's right on the frame. All or none: `BadPointer` for a
/// run outside the user half or an unresolved space, `OutOfMemory` when page tables run out, and
/// `NotPermitted` for a page the space already maps so that this shape would leave it writable
/// through one mapping and executable through another ([`map_refusal`]).
///
/// Takes `USER_SPACES` (rank `ADDRESS_SPACES`), then the mapping hold (`MAPPINGS`), and
/// keeps both to the end of the run; beneath them, the caller's capability table for the frame
/// read and `MEMORY_REGION` for each page table retyped. Never `IPC_TABLES`.
#[inline(never)]
fn address_space_layout_into(
    capability: crate::capability_object::Capability,
    name: u64,
    va: VirtualCpuAddress,
    mode: u64,
    frame_slot: u64,
) -> Result<i64, Error> {
    if !capability.rights().allows(Rights::WRITE) {
        return Err(Error::NotPermitted);
    }
    // The frame is read under the hold that maps and records it, so no sweep falls between the
    // read and the record (`revoke::MappingHold`). The space registry ranks above that hold.
    #[cfg(feature = "system_tests")]
    crate::delegation_pause::here(); // no lock held
    crate::user::with_user_address_space(name, |space| {
        let mut hold = crate::revoke::hold();
        let frame = hold
            .current_capability(frame_slot)
            .map_err(|_| Error::NoSuchSlot)?;
        let (phys, count, flags) = match *frame.object() {
            Object::DeviceFrame(phys, count) => (
                PhysicalMemoryAddress::new(phys),
                count,
                device_flags(frame.rights(), mode)?,
            ),
            Object::PageFrame(phys, count) => {
                // Code is W^X (`user_code` is never writable), so it needs only READ.
                let flags = match mode {
                    moho_abi::address_space::MAP_READ_WRITE => {
                        if !frame.rights().allows(Rights::WRITE) {
                            return Err(Error::NotPermitted);
                        }
                        page_tables::Flags::user_data()
                    }
                    moho_abi::address_space::MAP_CODE => {
                        if !frame.rights().allows(Rights::READ) {
                            return Err(Error::NotPermitted);
                        }
                        page_tables::Flags::user_code()
                    }
                    // `MAP_READ_ONLY`, the one mode left.
                    _ => {
                        if !frame.rights().allows(Rights::READ) {
                            return Err(Error::NotPermitted);
                        }
                        page_tables::Flags::user_read_only_data()
                    }
                };
                (phys, count, flags)
            }
            _ => return Err(Error::WrongObject),
        };
        // Both ends of the run, before any page is mapped; `system_call::proofs` shows the pages
        // between need no check of their own.
        let Some(last_va) = run_end_virtual_address(va, count.get()) else {
            return Err(Error::BadPointer);
        };
        if !page_tables::is_user_page_virtual_address::<crate::arch::mmu::Format>(va)
            || !page_tables::is_user_page_virtual_address::<crate::arch::mmu::Format>(last_va)
        {
            return Err(Error::BadPointer);
        }
        // An absent space fails here, before the loop spends a page table on it.
        let Some(space) = space else {
            return Err(Error::BadPointer);
        };
        let root = space.root();
        for k in 0..count.get() {
            let Some(page_phys) = k
                .checked_mul(page_tables::PAGE_SIZE)
                .and_then(|offset| phys.checked_add(offset))
            else {
                unmap_run_prefix(&mut hold, root, phys, va, k);
                return Err(Error::BadPointer);
            };
            let page_va = run_page_virtual_address(va, k);
            // `phys` is the object the capability names in both arms (§132 (what
            // `PageFrame::REVOKE` owes an overlapping run)).
            match space.map_physical_held(
                &mut hold,
                page_va,
                page_phys,
                flags,
                crate::revoke::PageMapSource::Capability(phys.get()),
            ) {
                Ok(()) => {
                    // The instruction fetcher must see what the writer stored, or the child
                    // takes an illegal-instruction fault at its entry; `user/loader.rs` does the
                    // same for the kernel's own loads.
                    if flags.is_user_executable() {
                        crate::arch::sync_icache(
                            crate::arch::mmu::phys_to_virt(page_phys).get(),
                            page_tables::PAGE_SIZE as usize,
                        );
                    }
                }
                // All or nothing: undo what this run mapped before it failed.
                Err(e) => {
                    unmap_run_prefix(&mut hold, root, phys, va, k);
                    return Err(map_refusal(e));
                }
            }
        }
        Ok(0)
    })
}

/// **A `DeviceFrame`'s mapping, under the frame rule**: `MAP_READ_WRITE` needs `WRITE` and maps
/// device read/write; `MAP_READ_ONLY` needs `READ` and maps device read-only even when the
/// capability holds `WRITE`, so a holder can be given a status page whose writes would reprogram
/// the device (an `e1000e`'s cause register, on the page that also holds its reset). `MAP_CODE` is
/// `NotPermitted`, since no device page is executable.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/1181-e1000e-receives-by-interrupt.
fn device_flags(rights: Rights, mode: u64) -> Result<page_tables::Flags, Error> {
    match mode {
        moho_abi::address_space::MAP_READ_WRITE if rights.allows(Rights::WRITE) => {
            Ok(page_tables::Flags::user_device())
        }
        moho_abi::address_space::MAP_READ_ONLY if rights.allows(Rights::READ) => {
            Ok(page_tables::Flags::user_device_read_only())
        }
        _ => Err(Error::NotPermitted),
    }
}

/// `AddressSpace::UNMAP`: take the page at `va` out of the space `name`, out of every core's TLB
/// and out of the space's mapping record (DECISIONS §162 (whether a holder can give up a mapping),
/// option A). Returns 0, `BadPointer` for an address that is misaligned or outside the user half,
/// or `InvalidArgument` when nothing is mapped there; no capability is read,
/// consumed or changed (both as §162's 2026-10-05 amendment rules). The TLB flush is
/// `mmu::unmap_user_at`'s, the function every revoke unmaps with. See nifeos/record:notes/unmap.md.
///
/// Takes `USER_SPACES` (rank `ADDRESS_SPACES`), then the mapping hold (`MAPPINGS`), the
/// order `MAP_INTO` takes them, so the two are ordered whole on one `va`.
#[inline(never)]
fn address_space_unmap(name: u64, va: VirtualCpuAddress) -> Result<i64, Error> {
    if !page_tables::is_user_page_virtual_address::<crate::arch::mmu::Format>(va) {
        return Err(Error::BadPointer);
    }
    crate::user::with_user_address_space(name, |space| {
        // A space that no longer resolves has nothing this capability can reach.
        let Some(space) = space else {
            return Err(Error::BadPointer);
        };
        let root = space.root();
        let mut hold = crate::revoke::hold();
        // Both halves, neither short-circuiting the other: a page with no record is still a window,
        // and a record with no page is still one a later revoke would act on.
        let unmapped = mmu::unmap_user_at(root, va);
        let forgotten = hold.forget_mapping_at(root, va);
        if unmapped.is_none() && forgotten.is_none() {
            return Err(Error::InvalidArgument);
        }
        Ok(0)
    })
}

/// The last virtual address of a `count`-page run starting at `va`, or `None` if the run does not
/// fit in a `u64`, or `count` is zero. The multiply is checked as well as the add. Both mapping
/// paths guard on it, and `system_call::proofs` proves it exact.
///
/// Name: ratified 2026-11-11 (UTC). Refused `run_end_va` (`va` abbreviates "virtual address").
pub(super) fn run_end_virtual_address(
    va: VirtualCpuAddress,
    count: u64,
) -> Option<VirtualCpuAddress> {
    va.checked_add(count.checked_sub(1)?.checked_mul(page_tables::PAGE_SIZE)?)
}

/// The address of page `page`, counted from 0, of a run that starts at `start`. The caller has
/// checked the run's end with [`run_end_virtual_address`], so the sum does not overflow for a page
/// of the run.
///
/// # Panics
///
/// Panics when `page` lies outside the checked run, because the sum overflows.
///
/// Name: provisional, minted 2026-12-24 (UTC) by lane/map-call-address-kinds.
pub(super) fn run_page_virtual_address(start: VirtualCpuAddress, page: u64) -> VirtualCpuAddress {
    let offset = page
        .checked_mul(page_tables::PAGE_SIZE)
        .expect("run_page_virtual_address: page outside the checked run");
    start
        .checked_add(offset)
        .expect("run_page_virtual_address: page outside the checked run")
}

/// The error a mapping method answers for a page it could not map: `NotPermitted` when the space
/// already maps the page so that this mapping would make it writable here and executable there
/// (claim 11; `moho_abi::Error::NotPermitted`'s second case), `OutOfMemory` when page tables or the
/// record could not be paid for, and `BadPointer` for a misaligned, already mapped or wrong-half
/// address or an unknown space. `MAP_INTO` and `PageFrame::MAP` both answer through it.
pub(super) fn map_refusal(e: page_tables::MapError) -> Error {
    match e {
        page_tables::MapError::WritableAndExecutable => Error::NotPermitted,
        page_tables::MapError::OutOfPageFrames => Error::OutOfMemory,
        _ => Error::BadPointer,
    }
}

/// Undo the first `mapped` pages of a failed run-map in the space rooted at `root`: unmap each
/// page and forget its mapping record, leaving the space as the call found it.
///
/// # BUGS
///
/// The page tables the prefix retyped are not returned: a region is spend-only, so a failed
/// multi-page map still costs the caller those tables. Recorded in nifeos/record:notes/frames.md.
pub(super) fn unmap_run_prefix(
    hold: &mut crate::revoke::MappingHold,
    root: PhysicalMemoryAddress,
    phys: PhysicalMemoryAddress,
    va: VirtualCpuAddress,
    mapped: u64,
) {
    for k in 0..mapped {
        let page_phys = phys
            .checked_add(
                k.checked_mul(page_tables::PAGE_SIZE)
                    .expect("unmap_run_prefix: page outside the checked run"),
            )
            .expect("unmap_run_prefix: page outside the checked run");
        let page_va = run_page_virtual_address(va, k);
        mmu::unmap_user_at(root, page_va);
        hold.forget_mapping(page_phys, root, page_va);
    }
}

/// `AddressSpace::WAIT` and `WAKE`: the checks every address wait method shares, then the scheduler.
/// The dispatcher faults a flags word other than `PRIVATE | WIDTH_32_BITS` before it arrives; a
/// direct caller passing one gets `InvalidArgument`, first. Then the right (`NotPermitted`), the
/// address (`BadPointer`), and last whether the space is the caller's own (`InvalidArgument`).
#[inline(never)]
fn address_space_address_wait(
    rights: Rights,
    space: u64,
    method: u64,
    va: VirtualCpuAddress,
    flags: u64,
    word: u64,
) -> Result<i64, Error> {
    if !moho_abi::address_wait::is_admitted(flags) {
        return Err(Error::InvalidArgument);
    }
    if !rights.allows(Rights::READ) {
        return Err(Error::NotPermitted);
    }
    if !va.is_multiple_of(4)
        || !<crate::arch::mmu::Format as page_tables::PageFormat>::is_in_half(
            page_tables::Half::Low,
            va.get(),
        )
    {
        return Err(Error::BadPointer);
    }
    if !sched::is_current_space(space) {
        return Err(Error::InvalidArgument);
    }
    if method == moho_abi::address_space::ADDRESS_WAIT {
        // The expected value is the low 32 bits; the size admitted is 32 (§269).
        sched::address_wait(space, va, word as u32).map(|r| r as i64)
    } else {
        Ok(sched::address_wake(space, va, word) as i64)
    }
}

/// **How many page-table entries one `LIST` call reads at most**, the descent included: one
/// table's worth. The contract keeps the number unpublished, so it can move with a measurement.
///
/// Name: provisional, minted 2026-12-10 (UTC) by milestone/1248-list-cursor-is-a-user-address;
/// the value is provisional too (nifeos/nife#4686, ruling A-ii).
pub const LIST_ENTRY_BUDGET: usize = 512;

/// `AddressSpace::LIST`: the first page the space `name` maps at or above `cursor`, a user virtual
/// address (0 to start). Writes the page's address and kind to argument registers 1 and 2 and
/// returns the address after it; or, when [`LIST_ENTRY_BUDGET`] entries run out first, writes
/// `cursor` and `moho_abi::address_space::UNMAPPED_GAP` and returns where to resume; or returns
/// `survey::DONE` when nothing is mapped at or above `cursor`. A misaligned cursor, or one past the
/// end of the user half, is `InvalidArgument`, and a dead space answers `DONE`.
///
/// Holds `ADDRESS_SPACES` (61) for the whole call, so the root `name` resolves to stays this
/// space's root, and `revoke::next_mapped_page` takes `SPACES` (`rank::MAPPINGS`) beneath it for
/// the walk. The kind comes from the leaf the walk read under `SPACES`: read here, after `SPACES`
/// drops, the tables could already be freed (a teardown, or a region reclaim's cut).
#[inline(never)]
fn address_space_list(
    frame: &mut TrapFrame,
    name: u64,
    cursor: VirtualCpuAddress,
) -> Result<i64, Error> {
    type Format = crate::arch::mmu::Format;
    let end = <Format as page_tables::PageFormat>::LOW_HALF_MAPPING_END;
    if cursor != VirtualCpuAddress::new(end)
        && !page_tables::is_user_page_virtual_address::<Format>(cursor)
    {
        return Err(Error::InvalidArgument);
    }
    let done = |frame: &mut TrapFrame| {
        frame.set_arg(1, 0);
        frame.set_arg(2, 0);
        Ok(moho_abi::survey::DONE as i64)
    };
    crate::user::with_user_address_space(name, |space| {
        // A dead space lists as empty, not refused: the capability is real and never widened.
        let Some(space) = space else {
            return done(frame);
        };
        match crate::revoke::next_mapped_page(space.root(), cursor, LIST_ENTRY_BUDGET) {
            None | Some(Ok(page_tables::NextMapped::End)) => done(frame),
            Some(Ok(page_tables::NextMapped::Page {
                virtual_address,
                flags,
            })) => {
                let kind = if flags.is_user_executable() {
                    moho_abi::address_space::MAP_CODE
                } else if flags.is_writable() {
                    moho_abi::address_space::MAP_READ_WRITE
                } else {
                    moho_abi::address_space::MAP_READ_ONLY
                };
                frame.set_arg(1, virtual_address.get());
                frame.set_arg(2, kind);
                let next = virtual_address
                    .checked_add(page_tables::PAGE_SIZE)
                    .ok_or(Error::InvalidArgument)?;
                Ok(next.get() as i64)
            }
            Some(Ok(page_tables::NextMapped::Gap { resume })) => {
                frame.set_arg(1, cursor.get());
                frame.set_arg(2, moho_abi::address_space::UNMAPPED_GAP);
                Ok(resume.get() as i64)
            }
            // The cursor passed the check above, so the walk refuses nothing it is handed.
            Some(Err(_)) => Err(Error::InvalidArgument),
        }
    })
}
