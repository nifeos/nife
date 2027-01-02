//! **The `PageFrame` methods**: map, slice and revoke. See nifeos/record:notes/system-call-boundary.md.
//!
//! Name: provisional (lane maintainer/near-ceiling-splits, 2026-10-12 UTC), for the module and the
//! file.

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};

use super::address_space::{
    map_refusal, run_end_virtual_address, run_page_virtual_address, unmap_run_prefix,
};
use super::*;
use crate::arch::mmu;

/// `PageFrame::MAP`: map the whole run the frame in `slot` names at consecutive pages from `va` in
/// the caller's own space, read/write for `MAP_READ_WRITE` and read-only for `MAP_READ_ONLY` (the
/// dispatcher has faulted any other `mode`), with page tables retyped from the region in `ut_slot`.
/// `page_frame_revoke` is the other half. Maps the run or none of it, and answers `NotPermitted`
/// for a writable run when the space already maps one of its pages as code ([`map_refusal`]).
///
/// It takes the slot, not the capability `invoke` read, and reads it again under the
/// [`MappingHold`](crate::revoke::MappingHold), which has the argument. A slot that no longer holds
/// a `PageFrame` answers `NoSuchSlot`, what a `MAP` made at that instant would have found.
///
/// Takes the mapping hold (`MAPPINGS`) for the whole run; beneath it, the caller's
/// capability table for the two slot reads and `MEMORY_REGION` for each page table retyped.
#[inline(never)]
pub(super) fn page_frame_map(
    slot: u64,
    va: VirtualCpuAddress,
    mode: u64,
    ut_slot: u64,
) -> Result<i64, Error> {
    #[cfg(feature = "system_tests")]
    crate::delegation_pause::here(); // no lock held
    let mut hold = crate::revoke::hold();
    let frame = hold
        .current_capability(slot)
        .map_err(|_| Error::NoSuchSlot)?;
    let Object::PageFrame(phys, count) = *frame.object() else {
        return Err(Error::NoSuchSlot);
    };
    let count = count.get();
    // Both ends, before anything is mapped, as `MAP_INTO` checks them.
    let Some(last_va) = run_end_virtual_address(va, count) else {
        return Err(Error::BadPointer);
    };
    if !page_tables::is_user_page_virtual_address::<crate::arch::mmu::Format>(va)
        || !page_tables::is_user_page_virtual_address::<crate::arch::mmu::Format>(last_va)
    {
        return Err(Error::BadPointer);
    }
    // Where a narrowed frame is confined: READ alone maps it to look, never to change it.
    let flags = if mode == moho_abi::address_space::MAP_READ_WRITE {
        if !frame.rights().allows(Rights::WRITE) {
            return Err(Error::NotPermitted);
        }
        page_tables::Flags::user_data()
    } else {
        if !frame.rights().allows(Rights::READ) {
            return Err(Error::NotPermitted);
        }
        page_tables::Flags::user_read_only_data()
    };
    // Under the hold only for the refusal order: a region destroyed after this read refuses to
    // retype, because it is generational (§16 (object revocation)).
    let ut = sched::current_capability(ut_slot).map_err(|_| Error::NoSuchSlot)?;
    let Object::MemoryRegion(region) = *ut.object() else {
        return Err(Error::WrongObject);
    };
    if !ut.rights().allows(Rights::WRITE) {
        return Err(Error::NotPermitted);
    }
    let root = mmu::current_user_root();
    // One invalidate for the whole run, when this drops.
    let mut batch = mmu::UserMapBatch::new();
    for k in 0..count {
        let Some(page_phys) = k
            .checked_mul(page_tables::PAGE_SIZE)
            .and_then(|offset| phys.checked_add(offset))
        else {
            unmap_run_prefix(&mut hold, root, phys, va, k);
            return Err(Error::BadPointer);
        };
        let page_va = run_page_virtual_address(va, k);
        // Recorded before the leaf, and refused there when the space already maps the page
        // executable: unrecordable means unmappable (§13 (capability revocation and untyped
        // reclamation)). The source is `phys`, the run's base, which a `REVOKE` scopes by
        // (DECISIONS §132 (what `PageFrame::REVOKE` owes an overlapping run)).
        let recorded = match hold.record_mapping(
            page_phys,
            root,
            page_va,
            flags,
            crate::revoke::PageMapSource::Capability(phys.get()),
        ) {
            Ok(recorded) => recorded,
            Err(e) => {
                unmap_run_prefix(&mut hold, root, phys, va, k);
                return Err(map_refusal(e));
            }
        };
        // Each table is recorded as it is retyped: its region need not be this space's, and its
        // `DESTROY` must find the table to cut it out of this walk (`revoke::revoke_region`).
        if let Err(e) = batch.map(page_va, page_phys, flags, || {
            hold.retype_table(region, root, page_va)
        }) {
            // All or nothing, as `MAP_INTO`.
            hold.forget_recorded(root, recorded);
            unmap_run_prefix(&mut hold, root, phys, va, k);
            return Err(map_refusal(e));
        }
    }
    Ok(0)
}

/// `PageFrame::SLICE`: a new capability, with the same rights, naming the `len` pages `first` pages
/// into the run in `slot`. Returns its slot. Needs `GRANT`; `InvalidArgument` for an empty or
/// out-of-range window, and `TableFull` when the caller's table is full.
/// `moho_abi::page_frame::SLICE` has the rules.
#[inline(never)]
pub(super) fn page_frame_slice(slot: u64, first: u64, len: u64) -> Result<i64, Error> {
    // The source is read under the table lock the slice is filed under, so no reclamation sweep
    // falls between the read and the filing (`sched::Delegation`).
    #[cfg(feature = "system_tests")]
    crate::delegation_pause::here(); // no lock held
    let slot = sched::grant_derived(slot, |src| {
        let Object::PageFrame(phys, count) = *src.object() else {
            return Err(Error::WrongObject);
        };
        if !src.rights().allows(Rights::GRANT) {
            return Err(Error::NotPermitted);
        }
        let (Some(end), Some(len)) = (first.checked_add(len), core::num::NonZeroU64::new(len))
        else {
            return Err(Error::InvalidArgument);
        };
        if end > count.get() {
            return Err(Error::InvalidArgument);
        }
        let base = first
            .checked_mul(page_frames::FRAME_BYTES)
            .and_then(|offset| phys.checked_add(offset))
            .ok_or(Error::InvalidArgument)?;
        Ok(crate::capability_object::page_frame_run_capability(
            base,
            len,
            src.rights(),
        ))
    })?;
    Ok(slot as i64)
}

/// `PageFrame::REVOKE`: un-share the run of `count` frames at `phys` from every holder and delete
/// every capability naming it, the caller's own included. The pages are not reclaimed; that is
/// `MemoryRegion::DESTROY` (§13 (capability revocation and untyped reclamation)).
///
/// `NotPermitted`, with nothing deleted or unmapped, when the invoker's capability in `slot` was
/// deleted after the system call read it ([`crate::sched::RevokeAuthority`]).
#[inline(never)]
pub(super) fn page_frame_revoke(
    slot: u64,
    phys: PhysicalMemoryAddress,
    count: core::num::NonZeroU64,
) -> Result<i64, Error> {
    // The seam holds the invoker after its rights check, so a test can take its capability away
    // before the sweep runs.
    #[cfg(feature = "system_tests")]
    crate::delegation_pause::here(); // no lock held
    let authority = crate::sched::RevokeAuthority {
        slot,
        object: Object::PageFrame(phys, count),
    };
    crate::revoke::revoke_page_frame_run(phys.get(), count.get(), Some(authority))?;
    Ok(0)
}
