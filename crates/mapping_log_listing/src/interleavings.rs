//! Every interleaving of `LIST` against a space's teardown. Run with `--cfg loom`.
//!
//! Two pages stand in for the space's tables: the root and one leaf table, which holds the one
//! mapping the log records. A page's owner word says whose memory it is. The space owns both while
//! it lives; a teardown hands a page back by writing [`REUSED`] into it after it releases the
//! registry, as the kernel's region destroy does. A reader that sees [`REUSED`] walked a freed
//! page table.
//!
//! Name: provisional, minted 2026-12-09 (UTC) by lane/address-space-list-bounded.

use std::vec::Vec;

use loom::sync::atomic::{AtomicUsize, Ordering};
use loom::sync::{Arc, Mutex};
use loom::thread;

/// A page the space still owns.
const SPACE: usize = 1;
/// A page given back to its region and handed to someone else.
const REUSED: usize = 2;

/// The root table's page and the leaf table's page.
const ROOT: usize = 0;
const LEAF: usize = 1;

/// The one mapped address.
const VIRTUAL_ADDRESS: u64 = 0x4000;

/// The space's entry in the registry `SPACES` guards: its root and its log of mapping records.
struct SpaceLog {
    root: usize,
    records: Vec<u64>,
}

/// `SPACES`: the registry of live spaces, here at most one.
struct Registry {
    space: Option<SpaceLog>,
}

/// Physical memory: each page's owner word.
struct Pages([AtomicUsize; 2]);

impl Pages {
    fn new() -> Self {
        Self([AtomicUsize::new(SPACE), AtomicUsize::new(SPACE)])
    }

    /// A walk of the space's tables for `virtual_address`: the root, then the leaf. `Err` names the
    /// first page the walk read after it had gone back.
    fn translate(&self, root: usize, virtual_address: u64) -> Result<u64, usize> {
        for page in [root, LEAF] {
            if self.0[page].load(Ordering::Relaxed) == REUSED {
                return Err(page);
            }
        }
        Ok(virtual_address)
    }

    fn give_back(&self, page: usize) {
        self.0[page].store(REUSED, Ordering::Relaxed);
    }
}

/// What one `LIST` step saw.
#[derive(PartialEq, Eq, Debug)]
enum Listed {
    /// A record whose leaf translated.
    Entry,
    /// No space, or no record.
    Done,
    /// The walk read a page that had gone back: the bug.
    ReadFreedTable,
}

/// `LIST` as `kernel/src/revoke.rs` has it (`next_mapped_page`): find the space, and walk its
/// tables, all under one hold of the registry.
fn list_under_the_lock(registry: &Mutex<Registry>, pages: &Pages) -> Listed {
    let registry = registry.lock().unwrap();
    let Some(space) = registry.space.as_ref() else {
        return Listed::Done;
    };
    let Some(&virtual_address) = space.records.first() else {
        return Listed::Done;
    };
    match pages.translate(space.root, virtual_address) {
        Ok(_) => Listed::Entry,
        Err(_) => Listed::ReadFreedTable,
    }
}

/// `AddressSpace::drop`: forget the space under the registry, then destroy the region that holds
/// its tables.
fn drop_space(registry: &Mutex<Registry>, pages: &Pages) {
    registry.lock().unwrap().space = None;
    pages.give_back(ROOT);
    pages.give_back(LEAF);
}

/// `revoke_region`'s cut: under the registry, cut the leaf table out of the walk and tombstone the
/// records beneath it; then the table's region goes back.
fn cut_leaf_table(registry: &Mutex<Registry>, pages: &Pages) {
    if let Some(space) = registry.lock().unwrap().space.as_mut() {
        space.records.clear();
    }
    pages.give_back(LEAF);
}

/// **Non-vacuity**: loom has no `cover!`, so each harness marks the outcomes it must see, in a real
/// atomic that survives across loom's executions, and fails if one was never reached
/// (`crates/memory_regions`' harnesses do the same).
struct Reached(core::sync::atomic::AtomicBool);

impl Reached {
    const fn new() -> Self {
        Self(core::sync::atomic::AtomicBool::new(false))
    }
    fn mark(&self) {
        self.0.store(true, core::sync::atomic::Ordering::Relaxed);
    }
    fn assert(&self, what: &str) {
        assert!(
            self.0.load(core::sync::atomic::Ordering::Relaxed),
            "vacuous harness: no execution ever reached {what}, so nothing was checked"
        );
    }
}

/// Run `list` against `tear_down` in every interleaving, and return what `list` saw in each.
fn race(
    list: fn(&Mutex<Registry>, &Pages) -> Listed,
    tear_down: fn(&Mutex<Registry>, &Pages),
    each: impl Fn(Listed) + Sync + Send + 'static,
) {
    let each = std::sync::Arc::new(each);
    loom::model(move || {
        let registry = Arc::new(Mutex::new(Registry {
            space: Some(SpaceLog {
                root: ROOT,
                records: std::vec![VIRTUAL_ADDRESS],
            }),
        }));
        let pages = Arc::new(Pages::new());
        let listing_thread = {
            let (registry, pages) = (Arc::clone(&registry), Arc::clone(&pages));
            thread::spawn(move || list(&registry, &pages))
        };
        tear_down(&registry, &pages);
        each(listing_thread.join().unwrap());
    });
}

/// **`LIST` never walks a freed table when the space is dropped under it.**
#[test]
fn a_listing_racing_a_drop_never_walks_a_freed_table() {
    static LISTED: Reached = Reached::new();
    static GONE: Reached = Reached::new();
    race(list_under_the_lock, drop_space, |seen| match seen {
        Listed::Entry => LISTED.mark(),
        Listed::Done => GONE.mark(),
        Listed::ReadFreedTable => panic!("LIST walked a table its space had given back"),
    });
    LISTED.assert("a listing that ran before the drop");
    GONE.assert("a listing that found the space gone");
}

/// **`LIST` never walks a table a region reclaim has cut out and given back.**
#[test]
fn a_listing_racing_a_table_cut_never_walks_the_cut_table() {
    static LISTED: Reached = Reached::new();
    static RECORD_GONE: Reached = Reached::new();
    race(list_under_the_lock, cut_leaf_table, |seen| match seen {
        Listed::Entry => LISTED.mark(),
        Listed::Done => RECORD_GONE.mark(),
        Listed::ReadFreedTable => panic!("LIST walked a table the reclaim had cut and given back"),
    });
    LISTED.assert("a listing that ran before the cut");
    RECORD_GONE.assert("a listing that found the record tombstoned");
}

/// The falsification witness: `LIST` in the shape it had before the fix, and loom finding it.
///
/// It found the record under the registry, released it, and only then walked the tables. The
/// assertion is inverted on purpose: this harness passes only when loom finds an execution in which
/// that walk reads a page the teardown already gave back, for each of the two teardowns.
#[test]
fn listing_after_the_lock_drops_walks_a_freed_table_and_this_model_finds_it() {
    fn list_with_the_gap(registry: &Mutex<Registry>, pages: &Pages) -> Listed {
        let (root, virtual_address) = {
            let registry = registry.lock().unwrap();
            let Some(space) = registry.space.as_ref() else {
                return Listed::Done;
            };
            let Some(&virtual_address) = space.records.first() else {
                return Listed::Done;
            };
            (space.root, virtual_address)
        };
        // The gap: the registry is released, and the tables are walked anyway.
        match pages.translate(root, virtual_address) {
            Ok(_) => Listed::Entry,
            Err(_) => Listed::ReadFreedTable,
        }
    }

    static AFTER_DROP: Reached = Reached::new();
    race(list_with_the_gap, drop_space, |seen| {
        if seen == Listed::ReadFreedTable {
            AFTER_DROP.mark();
        }
    });
    AFTER_DROP.assert("a walk of a table the drop gave back, which the fix closes");

    static AFTER_CUT: Reached = Reached::new();
    race(list_with_the_gap, cut_leaf_table, |seen| {
        if seen == Listed::ReadFreedTable {
            AFTER_CUT.mark();
        }
    });
    AFTER_CUT.assert("a walk of a table the cut gave back, which the fix closes");
}
