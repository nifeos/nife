#![doc = include_str!("lib.md")]
//! Name: provisional, minted 2026-12-09 (UTC) by lane/region-sweep-bind-race.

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
/// a holder that can run holds never goes.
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
