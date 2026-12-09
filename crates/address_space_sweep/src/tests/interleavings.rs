//! Every interleaving of the region sweep against a bind. Run with `--cfg loom`
//! (`script/interleaving-check`).
//!
//! Lock-based, so loom searches the interleaving of critical sections, not memory orderings: the
//! model assumes the registry's lock gives mutual exclusion. The registry here holds two entries,
//! not the kernel's 1,056, because the search is exponential in the interleavings and nothing in
//! the protocol depends on capacity. The sweep step is the crate's own [`take_next`] and
//! [`sweep_takes`], the code the kernel runs.
//!
//! Name: provisional, minted 2026-12-09 (UTC) by lane/region-sweep-bind-race.

use loom::sync::{Arc, Mutex};
use loom::thread;

use crate::*;

/// Reachability across every execution loom runs, so a harness whose interesting branch is never
/// reached fails instead of passing vacuously. A real atomic on purpose: a loom one would reset
/// with each execution. The same device as `memory_regions`' interleavings.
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

/// A registry entry: the space's root page and its holder, a thread id, if one holds it.
#[derive(Clone, Copy)]
struct Entry {
    root: u64,
    holder: Option<u32>,
}

type Registry = Table<Entry, 2>;

/// The region being reclaimed.
const SPAN: core::ops::Range<u64> = 0x1000..0x2000;

/// The scheduler's answer in this model: the bound thread is a fresh embryo, which can run.
fn holding(entry: &Entry) -> Holding {
    match entry.holder {
        None => Holding::Unbound,
        Some(_) => Holding::CanRun,
    }
}

/// `bind_user_address_space`: under the registry's lock, give an unbound space to thread 7.
/// `true` if this bind gave it, after which thread 7 may run on its root.
fn bind(registry: &Mutex<Registry>, key: generational_table::Key<Entry>) -> bool {
    let mut registry = registry.lock().unwrap();
    match registry.get_mut(key) {
        Some(entry) if entry.holder.is_none() => {
            entry.holder = Some(7);
            true
        }
        _ => false,
    }
}

/// One region sweep, the way `reap_address_spaces_in_region` runs it: one hold per victim, the
/// choice and the removal inside it, the drop after it. Returns the roots it dropped.
fn sweep(registry: &Mutex<Registry>) -> Vec<u64> {
    let mut dropped = Vec::new();
    let mut cursor = 0;
    loop {
        let taken = take_next(&mut *registry.lock().unwrap(), cursor, |entry| {
            sweep_takes(holding(entry), SPAN.contains(&entry.root))
        });
        let Some((slot, entry)) = taken else { break };
        cursor = slot + 1;
        // The kernel drops the space here, with the lock released, and frees its root.
        dropped.push(entry.root);
    }
    dropped
}

/// **The sweep never drops a space that a bind gave a thread that can run** (nifeos/record#521's
/// model 5). One thread sweeps the region; the other binds an unbound space rooted in it to a new
/// thread, which would then run on that root. Whichever wins, the other sees its result: a bound
/// space stays, or the bind finds no space.
#[test]
fn a_sweep_racing_a_bind_never_drops_the_bound_space() {
    static BIND_WON: Reached = Reached::new();
    static SWEEP_WON: Reached = Reached::new();

    loom::model(|| {
        let registry = Arc::new(Mutex::new(Registry::new()));
        let key = registry
            .lock()
            .unwrap()
            .insert(Entry {
                root: 0x1000,
                holder: None,
            })
            .unwrap();

        let binder = {
            let registry = Arc::clone(&registry);
            thread::spawn(move || bind(&registry, key))
        };
        let dropped = sweep(&registry);
        let bound = binder.join().unwrap();

        if bound {
            assert!(
                !dropped.contains(&0x1000),
                "the sweep dropped a space a thread that can run was given"
            );
            assert!(registry.lock().unwrap().contains_key(key));
            BIND_WON.mark();
        } else {
            assert_eq!(dropped, [0x1000], "an unbound space in the span must go");
            SWEEP_WON.mark();
        }
    });

    BIND_WON.assert("an execution in which the bind ran first and the sweep kept the space");
    SWEEP_WON.assert("an execution in which the sweep took the space and the bind found none");
}

/// **The falsification witness: the two-step sweep, and loom finding the space it frees under a
/// bound thread.**
///
/// The kernel's sweep as it stood before one critical section: choose a victim under one hold,
/// give the lock back, and remove the name under a second hold without asking again whether
/// anything holds it. Kept here, not in the crate's interface, so nothing outside a loom run can
/// call it. The assertion is inverted on purpose: this harness passes only when loom finds an
/// execution in which the bind succeeded and the sweep still dropped the space.
#[test]
fn the_two_step_sweep_drops_a_bound_space_and_this_model_finds_it() {
    static DROPPED_WHILE_BOUND: Reached = Reached::new();

    fn sweep_in_two_steps(registry: &Mutex<Registry>) -> Vec<u64> {
        let mut dropped = Vec::new();
        loop {
            // 1. Choose under one hold.
            let victim = registry.lock().unwrap().iter().find_map(|(key, entry)| {
                sweep_takes(holding(entry), SPAN.contains(&entry.root)).then_some(key)
            });
            let Some(key) = victim else { break };
            // 2. Remove under a second, without a recheck. A bind fits between the two.
            let removed = registry.lock().unwrap().remove(key);
            if let Some(entry) = removed {
                dropped.push(entry.root);
            }
        }
        dropped
    }

    loom::model(|| {
        let registry = Arc::new(Mutex::new(Registry::new()));
        let key = registry
            .lock()
            .unwrap()
            .insert(Entry {
                root: 0x1000,
                holder: None,
            })
            .unwrap();

        let binder = {
            let registry = Arc::clone(&registry);
            thread::spawn(move || bind(&registry, key))
        };
        let dropped = sweep_in_two_steps(&registry);
        if binder.join().unwrap() && dropped.contains(&0x1000) {
            DROPPED_WHILE_BOUND.mark();
        }
    });

    DROPPED_WHILE_BOUND.assert(
        "an execution in which a bind succeeded and the two-step sweep still dropped the space, \
         which is the race one critical section closes and this model must be able to see",
    );
}
