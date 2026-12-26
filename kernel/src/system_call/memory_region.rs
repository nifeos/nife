//! **The `MemoryRegion` methods**: map, retype, split, destroy, destroy a subtree and the usage
//! records, and the arm
//! of [`invoke`] that decodes them. See nifeos/record:notes/system-call-boundary.md.
//!
//! Name: provisional (lane maintainer/near-ceiling-splits, 2026-10-12 UTC), for the module and the
//! file.

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};

use super::*;
use crate::arch::mmu;

/// **The `MemoryRegion` arm of [`invoke`]**: the WRITE check each spending method
/// asks for, then the method's out-of-line body.
///
/// `#[inline(always)]`, unlike the bodies, because this is decoder and `script/fastpath-footprint`
/// counts it inside `system_call_entry` (nifeos/record:notes/system-call-boundary.md).
///
/// Name: provisional (lane maintainer/long-function-paydown-invoke, 2026-10-12 UTC).
#[inline(always)]
pub(super) fn memory_region_invoke(
    capability: crate::capability_object::Capability,
    region: u64,
    method: u64,
    [a0, a1, a2]: [u64; 3],
) -> Result<i64, Error> {
    match method {
        moho_abi::memory_region::MAP => {
            if !capability.rights().allows(Rights::WRITE) {
                return Err(Error::NotPermitted);
            }
            memory_region_map(region, VirtualCpuAddress::new(a0))
        }
        moho_abi::memory_region::RETYPE_OBJECT => {
            if !capability.rights().allows(Rights::WRITE) {
                return Err(Error::NotPermitted);
            }
            super::retype::memory_region_retype_object(capability, region, a0, a1, a2)
        }
        moho_abi::memory_region::RETYPE => {
            if !capability.rights().allows(Rights::WRITE) {
                return Err(Error::NotPermitted);
            }
            memory_region_retype(capability, region, a0)
        }
        moho_abi::memory_region::SPLIT => {
            if !capability.rights().allows(Rights::WRITE) {
                return Err(Error::NotPermitted);
            }
            memory_region_split(capability, region, a0)
        }
        moho_abi::memory_region::DESTROY => {
            if !capability.rights().allows(Rights::WRITE) {
                return Err(Error::NotPermitted);
            }
            memory_region_destroy(region)
        }
        moho_abi::memory_region::DESTROY_SUBTREE => {
            if !capability.rights().allows(Rights::WRITE) {
                return Err(Error::NotPermitted);
            }
            memory_region_destroy_subtree(region)
        }
        // `ENUMERATE` alone, checked inside: learning what a budget went to is not the authority
        // to spend it (DECISIONS §225 (`free` sees the machine and your share)).
        moho_abi::memory_region::USAGE => memory_region_usage(capability, region, a0),
        _ => Err(Error::WrongObject),
    }
}

/// `MemoryRegion::MAP`: retype a page out of the region and map it, writable, at `va` in the
/// caller's own address space. The mode word must be `MAP_READ_WRITE`, which the dispatcher has
/// already checked, so it is not passed here. The page and any page tables come from the region, so
/// the kernel allocates nothing. Returns 0; `BadPointer` for a `va` that cannot be mapped,
/// `OutOfMemory` when the region or the mapping record cannot be paid for.
///
/// Takes the mapping hold ([`MappingHold`](crate::revoke::MappingHold), `MAPPINGS`) across
/// the retype, the map and the record, so a `DESTROY` either refuses the retype or finds the
/// record; beneath it, `MEMORY_REGION` for each page retyped.
#[inline(never)]
pub(super) fn memory_region_map(region: u64, va: VirtualCpuAddress) -> Result<i64, Error> {
    // Before the retype, or each refused address spends a page of the caller's region. An
    // already-mapped `va` still costs one page.
    if !page_tables::is_user_page_virtual_address::<crate::arch::mmu::Format>(va) {
        return Err(Error::BadPointer);
    }
    #[cfg(feature = "system_tests")]
    crate::delegation_pause::here(); // no lock held
    let mut hold = crate::revoke::hold();
    let root = mmu::current_user_root();
    // The leaf's page, then its record, then the tables, each table recorded as it is retyped:
    // `DESTROY` must find the tables to cut them out of this walk before the pages go back
    // (`revoke::revoke_region`).
    let Some(phys) = crate::memory_region::retype_page(region) else {
        return Err(Error::OutOfMemory);
    };
    // Recorded before the leaf, as every mapping is: no record, no mapping (§13 (capability
    // revocation and untyped reclamation)). No capability names the page, and it is fresh, so the
    // record's writable-and-executable check finds nothing to refuse.
    let flags = page_tables::Flags::user_data();
    let recorded = hold
        .record_mapping(
            PhysicalMemoryAddress::new(phys),
            root,
            va,
            flags,
            crate::revoke::PageMapSource::NoCapability,
        )
        .map_err(|_| Error::OutOfMemory)?;
    match mmu::map_current_user_page_frame(va, PhysicalMemoryAddress::new(phys), flags, || {
        hold.retype_table(region, root, va)
    }) {
        Ok(()) => Ok(0),
        Err(e) => {
            hold.forget_recorded(root, recorded);
            Err(match e {
                page_tables::MapError::OutOfPageFrames => Error::OutOfMemory,
                _ => Error::BadPointer, // misaligned, already mapped, or wrong half
            })
        }
    }
}

/// `MemoryRegion::RETYPE`: retype `requested` pages (`0` meaning one) into one `PageFrame`
/// capability over the run (§102 (a Frame names a run of pages)), mapped nowhere yet. Returns the
/// slot; `OutOfMemory` when the region is short, and `TableFull` when the caller's table is full.
/// The frame carries the budget's rights and no others (milestone 824 (a retype mints no right its
/// budget lacks)), so `GRANT` is delegated down the budget tree and never minted at a leaf.
///
/// Holds the region from the carve to the grant
/// ([`RunInFlight`](crate::memory_region::RunInFlight)), so a `DESTROY` of it in that window
/// answers `WrongState` and frees nothing. Takes `MEMORY_REGION` for the carve and again when the
/// hold ends, and the grant's locks between, never two of them at once.
///
/// # BUGS
///
/// - A full capability table leaves the run retyped and unnamed until the region is destroyed.
/// - `RETYPE_OBJECT`'s arms have the same shape: an object nobody can name.
#[inline(never)]
pub(super) fn memory_region_retype(
    capability: Capability,
    region: u64,
    requested: u64,
) -> Result<i64, Error> {
    // Held from the carve until the grant has filed the capability, so a `DESTROY` in between
    // refuses rather than freeing a run this call is about to name. The hold ends when `run`
    // drops, after the grant or on any refusal before it, with no lock held.
    let run =
        crate::memory_region::retype_run_in_flight(region, requested).ok_or(Error::OutOfMemory)?;
    #[cfg(feature = "system_tests")]
    crate::delegation_pause::here(); // no lock held
    // The run is non-empty by construction (`memory_region::retype_run_in_flight` maps a zero count
    // to one).
    let count = core::num::NonZeroU64::new(run.count).ok_or(Error::OutOfMemory)?;
    // `mint_child`, the inheriting mint `split_never_widens_rights` proves.
    let slot = sched::grant(capability.mint_child(Object::PageFrame(run.phys, count)))
        .map_err(|_| Error::TableFull)?;
    drop(run);
    Ok(slot as i64)
}

/// `MemoryRegion::SPLIT`: carve a child region of `count` pages off this one, so a spawner can
/// give each child its own reclaimable region. Returns the child's slot, or, with the parent left
/// as it was: `OutOfMemory` when the region is short, `SystemTableFull` when the region table is
/// full (or the subtree at its region ceiling), and `TableFull` when the caller's table is full.
#[inline(never)]
pub(super) fn memory_region_split(
    capability: crate::capability_object::Capability,
    region: u64,
    count: u64,
) -> Result<i64, Error> {
    let child = crate::memory_region::split(region, count)?;
    // A fresh mint, so it must not widen by hand: the child gets this capability's rights,
    // never more (`split_never_widens_rights` proves `mint_child`). A full table gives the child
    // back; it is childless and at the top of the parent's watermark, so `destroy` undoes it.
    match sched::grant(capability.mint_child(crate::capability_object::Object::MemoryRegion(child)))
    {
        Ok(slot) => Ok(slot as i64),
        Err(_) => {
            crate::memory_region::destroy(child);
            Err(Error::TableFull)
        }
    }
}

/// `MemoryRegion::DESTROY`: reclaim this region and every object retyped from it, and return the
/// memory (§16 (object revocation)). `WrongState` while a live thread occupies it or while it
/// has children. A `RETYPE` of the region still in flight, between its carve and its grant, counts
/// as a use and also answers `WrongState`. Every capability to a reclaimed object is stale on its
/// next use.
#[inline(never)]
pub(super) fn memory_region_destroy(region: u64) -> Result<i64, Error> {
    sched::reclaim_region(region).map_err(|_| Error::WrongState)?;
    Ok(0)
}

/// `MemoryRegion::DESTROY_SUBTREE`: reclaim this region, every region split from it at any depth
/// and every object retyped from any of them, and return the region's whole run (decision 0321
/// (reclaiming a whole region subtree)). The first call marks the subtree closing, so no object
/// or split lands in it again. `WrongState` while a resident anywhere in it refuses, a run in it is
/// in flight, or a region below it is counted by another reclaim; the subtree stays closed and a
/// retry finishes it. `WrongState` too for a region already gone. Every capability to a reclaimed
/// object is stale on its next use.
///
/// Name: provisional, minted 2026-12-10 (UTC) by lane/memory-region-destroy-subtree.
#[inline(never)]
pub(super) fn memory_region_destroy_subtree(region: u64) -> Result<i64, Error> {
    sched::reclaim_subtree(region).map_err(|_| Error::WrongState)?;
    Ok(0)
}

/// `MemoryRegion::USAGE`: how many pages of the region went to `record`. Needs `ENUMERATE`. The
/// dispatcher faults a `record` that is not a `moho_abi::usage` record before it arrives; a direct
/// caller passing one gets `InvalidArgument`, checked before the region is looked up. `Gone` for a
/// region that no longer resolves.
#[inline(never)]
pub(super) fn memory_region_usage(
    capability: crate::capability_object::Capability,
    region: u64,
    record: u64,
) -> Result<i64, Error> {
    if !capability.rights().allows(Rights::ENUMERATE) {
        return Err(Error::NotPermitted);
    }
    if !moho_abi::usage::is_known(record) {
        return Err(Error::InvalidArgument);
    }
    crate::memory_region::usage_record(region, record)
        .map(|pages| pages as i64)
        .ok_or(Error::Gone)
}
