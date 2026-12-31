//! **`MemoryRegion::RETYPE_OBJECT`**: a kernel object made in a region's memory, and the capability to
//! it filed in the caller's table.
//!
//! The third word is a floor: the capability lands in the first free slot at or above it, and `0`
//! is the first free slot. A `std` program's low slots are fixed by number and an empty one means
//! "not granted" (`std_runtime_contract`), so what it makes for itself must land above them.
//!
//! Name: provisional (milestone 812's lane, 2026-10-10 UTC).

use moho_abi::Error;

use crate::capability_object::{Capability, Object, Rights};
use crate::sched;

/// `MemoryRegion::RETYPE_OBJECT`: retype a page of `region` into a kernel object of `kind` and file a
/// capability to it at or above `floor`; returns the slot. The object lives in the carved page, and
/// the region is pinned: a live endpoint's page must never be freed under a blocked thread.
/// `space_slot` names the address space a `PROCESS` holds. Refuses with `OutOfMemory` when the
/// region is short, `SystemTableFull` when the kernel's registry for the kind is full, and
/// `TableFull` when the caller's table is; the dispatcher has already faulted an unknown kind.
///
/// Every kind carries the budget's rights and no others, through `budget.mint_child` (milestone
/// 824 (a retype mints no right its budget lacks)). The root budget is `INTERFACE_RIGHTS`, so the
/// progenitor still gets every right on what it makes.
///
/// # BUGS
///
/// - After the early free-slot check and before `grant_from` files the process capability, another
///   thread of the caller's process can take the last free slot at or above `floor`; the process
///   is then made and bound to the space, unnamed, until its region is destroyed, and `grant_from`
///   answers `TableFull`. The early check reads only occupied slots, so a retired slot at or above
///   `floor` also passes it and reaches the same outcome.
///
/// Name: ratified 2026-11-11 (UTC), beside its neighbors `memory_region_retype` and
/// `memory_region_split`. Refused `memory_region_retype_obj` (abbreviates "object").
#[inline(never)]
pub(super) fn memory_region_retype_object(
    budget: Capability,
    region: u64,
    kind: u64,
    space_slot: u64,
    floor: u64,
) -> Result<i64, Error> {
    match kind {
        moho_abi::object_type::RENDEZVOUS => {
            let ep = sched::create_rendezvous_from(region)?;
            // The budget's rights, never a hand-written list, which would stop being full the
            // day a right is added.
            let slot = sched::grant_from(floor, budget.mint_child(Object::Rendezvous(ep, 0)))
                .map_err(|_| Error::TableFull)?;
            Ok(slot as i64)
        }
        // The page becomes the root table, and the region backs the space's tables and records
        // (nifeos/record:design/init-and-granular-spawn.md).
        moho_abi::object_type::ADDRESS_SPACE => {
            let name = crate::user::user_address_space_create(region)?;
            let slot = sched::grant_from(floor, budget.mint_child(Object::AddressSpace(name)))
                .map_err(|_| Error::TableFull)?;
            Ok(slot as i64)
        }
        // An embryo, in no queue and not runnable until `CONFIGURE` and `START`.
        moho_abi::object_type::THREAD_CONTROL_BLOCK => {
            let tid = sched::create_thread_control_block(region)?;
            let slot = sched::grant_from(floor, budget.mint_child(Object::ThreadControlBlock(tid)))
                .map_err(|_| Error::TableFull)?;
            Ok(slot as i64)
        }
        moho_abi::object_type::NOTIFICATION => {
            let id = sched::create_notification_from(region)?;
            let slot = sched::grant_from(floor, budget.mint_child(Object::Notification(id)))
                .map_err(|_| Error::TableFull)?;
            Ok(slot as i64)
        }
        moho_abi::object_type::TIMER => {
            let id = sched::create_timer_from(region)?;
            let slot = sched::grant_from(floor, budget.mint_child(Object::Timer(id)))
                .map_err(|_| Error::TableFull)?;
            Ok(slot as i64)
        }
        // `space_slot` needs `WRITE` on the space; the capability stays with the caller, and the
        // process becomes the space's holder.
        moho_abi::object_type::PROCESS => {
            let space = sched::current_capability(space_slot).map_err(|_| Error::NoSuchSlot)?;
            let crate::capability_object::Object::AddressSpace(name) = *space.object() else {
                return Err(Error::WrongObject);
            };
            if !space.rights().allows(Rights::WRITE) {
                return Err(Error::NotPermitted);
            }
            if !sched::has_free_slot_from(floor) {
                return Err(Error::TableFull);
            }
            let pid = sched::create_process_from(region, name)?;
            let slot = sched::grant_from(floor, budget.mint_child(Object::Process(pid)))
                .map_err(|_| Error::TableFull)?;
            Ok(slot as i64)
        }
        // The dispatcher faults every kind `moho_abi::object_type` does not number.
        _ => Err(Error::InvalidArgument),
    }
}
