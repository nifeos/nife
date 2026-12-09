//! **The address-space sweep's step, as pure logic**: when a kernel reclaims a memory region, it
//! takes out of its address-space registry every space the region ends. This crate is the rule
//! for which entry goes ([`sweep_takes`]) and the step that finds the next one and removes it
//! ([`take_next`]), so the host tests count its work and loom checks it against a concurrent bind.
//!
//! The model, in one screen. The registry is a [`generational_table::Table`] behind one lock. Each
//! entry is a space and, if something holds it, its holder. A sweep must drop each space it takes
//! with the lock released, because the drop takes other locks, so it gives the lock back between
//! victims. Two rules follow.
//!
//! - **Choose and remove in one borrow.** A bind that gives an unbound space to a new thread takes
//!   the same lock. A sweep that chose its victim under one hold and removed it under a second
//!   would remove a space that a bind had given to a runnable thread between the two, and drop its
//!   root page table while that thread is about to run on it. [`take_next`] takes `&mut` the
//!   table, so the choice and the removal are one critical section by construction.
//! - **Resume after the victim's slot.** Rescanning from slot 0 after every victim costs O(S²)
//!   for S spaces. [`take_next`] returns the victim's slot, and the caller resumes at the slot
//!   after it, so one sweep visits each slot at most once.
//!
//! ```
//! use address_space_sweep::{Holding, sweep_takes, take_next};
//! use generational_table::Table;
//!
//! // (root page, holding): two spaces in the span, one a runnable thread holds.
//! let mut registry: Table<(u64, Holding), 4> = Table::new();
//! registry.insert((0x1000, Holding::Unbound)).unwrap();
//! registry.insert((0x2000, Holding::CanRun)).unwrap();
//! registry.insert((0x3000, Holding::Corpse)).unwrap();
//!
//! let span = 0x1000..0x4000;
//! let mut cursor = 0;
//! let mut dropped = Vec::new();
//! // Each pass is one hold of the registry's lock; the drop happens after it.
//! while let Some((slot, (root, _))) = take_next(&mut registry, cursor, |&(root, holding)| {
//!     sweep_takes(holding, span.contains(&root))
//! }) {
//!     cursor = slot + 1;
//!     dropped.push(root);
//! }
//! assert_eq!(dropped, [0x1000, 0x3000]);
//! assert_eq!(registry.len(), 1, "the runnable thread's space stays");
//! ```
//!
//! Name: provisional, minted 2026-12-09 (UTC) by lane/region-sweep-bind-race, for the sweep that
//! the kernel's `reap_address_spaces_in_region` runs.

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

use generational_table::Table;

/// **What holds a space, as the sweep sees it** (name provisional): the registry's own record
/// for an unbound space, and the scheduler's answer for a bound one, read under one hold of the
/// scheduler's table.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/region-sweep-bind-race.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Holding {
    /// Nothing holds the space: it was built and never bound.
    Unbound,
    /// The holder's name no longer resolves: its thread was reaped or its process ended with no
    /// member.
    Gone,
    /// The holding thread is a corpse no core stands on, so nothing will install its root again.
    Corpse,
    /// The holder can still run in the space, an embryo or a corpse still on its core included.
    CanRun,
}

/// **Does the sweep take this space?** `holding` is what holds it and `root_in_span` whether its
/// root page lies in the region being reclaimed.
///
/// An unbound space or a corpse's space goes when its root is in the span. A space whose holder
/// is gone goes wherever its root lives, because its holder was removed with the region. A space
/// a runnable holder holds never goes.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/region-sweep-bind-race.
#[must_use]
pub const fn sweep_takes(holding: Holding, root_in_span: bool) -> bool {
    match holding {
        Holding::Unbound | Holding::Corpse => root_in_span,
        Holding::Gone => true,
        Holding::CanRun => false,
    }
}

/// **Find the first entry at slot `from` or later that `takes` accepts, and remove it**, in one
/// borrow of `table`. Returns the victim's slot and the entry, or `None` when no entry from `from`
/// on is taken.
///
/// The caller holds the table's lock for the whole call, so nothing can change an entry between
/// the choice and the removal, and drops the entry after it gives the lock back. It resumes at
/// `slot + 1`, which loses nothing: a slot below the cursor was examined and kept, or removed, and
/// a removal never moves another entry to a lower slot. An entry that becomes takeable below the
/// cursor after the cursor passed it is not taken by this sweep.
///
/// `takes` runs once for each live entry from `from` up to and including the victim.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/region-sweep-bind-race.
pub fn take_next<T, const N: usize>(
    table: &mut Table<T, N>,
    from: usize,
    mut takes: impl FnMut(&T) -> bool,
) -> Option<(usize, T)> {
    let (slot, key) = table
        .iter_from_slot_index(from)
        .find(|&(_, _, entry)| takes(entry))
        .map(|(slot, key, _)| (slot, key))?;
    table.remove(key).map(|entry| (slot, entry))
}

#[cfg(test)]
mod tests;
