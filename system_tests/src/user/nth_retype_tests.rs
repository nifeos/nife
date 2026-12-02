//! **`login` survives a failed retype at every point of a login** (milestone 757 (a test kernel
//! fails a process on its Nth retype), provisional; raised by milestone 745 (count the error paths
//! no test reaches) and approved by calef on 2026-10-04 UTC).
//!
//! `crate::retype_fault` makes the kernel refuse one thread's Nth retype as though the region were
//! empty. This sweeps N over one whole login against `login` and after each run compares its
//! capability table and region usage with their values before the sweep: a forgotten `capability_delete`
//! or split child crashes nothing, and those two counters keep the evidence. It shares
//! `login_tests`' one `login` and leaves it as it found it; one portable body (§19 (architectural
//! parity is a tenet)). See nifeos/record:notes/untested-error-paths.md, "The retype-fault sweep of `login`".

//! # BUGS
//!
//! - **One program, one exchange.** `login`'s start-up, a login that opens a schedule, and the
//!   other services' cleanup paths are not swept: each needs a fresh `login` per N, a teardown
//!   `holding.rs` cannot do. All of it is
//!   `nifeos/record:design/roadmap/0786-sweep-the-other-long-lived-services-under-the-retype-fault.md`.
//! - **x86_64 skips the `login` sweep** (its test boot attaches no RedoxFS disk);
//!   [`the_nth_retype_fails_as_an_empty_region_would_and_no_other`] runs there too.
//! - **It sees leaks, not wrong answers past the first**: beyond `DENIED`, a working next exchange
//!   and the two counters, nothing is checked.

use credential_contract::fixture::BOB;
use login_service as ls;

use super::login_tests::{free_terminal, wired};
use super::*;
use crate::capability_object::Object;
use crate::{retype_fault, sched};

/// A sweep that has not reached the end of a login by this N has found a program that retypes
/// without bound, which is a finding of its own. A clean login was measured at well under this (the
/// roadmap block has the count).
const MAXIMUM_N: u64 = 256;

/// What a failed retype must leave unchanged: the occupied slots of `login`'s table, and for each
/// region it holds, how many pages that region has spent, less the page tables it paid for
/// `login`'s own `process_builder::SCRATCH_WINDOW`.
///
/// Those tables are the one thing a login may add that no cleanup path owes back. `login`'s scratch
/// cursor walks the window build by build, and the first time it reaches each 2 MiB the builder pays
/// one last-level table from `own_ut`, at most `SCRATCH_TABLE_PAGES` in a lifetime. Which login
/// makes the crossing depends on how many scratch pages every earlier build took, so a change to a
/// program's size or to the tests before this one moves it into the sweep. Every other page still
/// counts: a frame, an object, a split child, or a table for any other address.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Census {
    occupied: usize,
    /// `(slot, region, pages spent less scratch tables)` for each `MemoryRegion` capability, by
    /// slot, in the first `held` entries. Bounded small and not per-slot: a
    /// `[Option<_>; CAPABILITY_TABLE_SLOTS]` here is a 1.5 KiB value at 64 slots, copied through
    /// every frame (milestone 754 (the capability table grows to 64 slots)).
    regions: [(usize, u64, u64); MAXIMUM_REGIONS_HELD],
    held: usize,
}

/// More memory regions than `login` has ever held at once, with room; `census` panics past it.
const MAXIMUM_REGIONS_HELD: usize = 8;

fn census(tid: crate::thread::ThreadId) -> Census {
    let mut regions = [(0, 0, 0); MAXIMUM_REGIONS_HELD];
    // Each held region's physical span, beside `regions`, for `scratch_tables`.
    let mut spans = [(0, 0); MAXIMUM_REGIONS_HELD];
    let mut held = 0;
    for slot in 0..crate::capability_object::CAPABILITY_TABLE_SLOTS {
        // One slot per lock acquisition: `memory_region::usage` takes a lock of higher rank than the
        // capability table's, so it must run after the table is released (the lock-order check
        // panicked on exactly this at the first push).
        let capability = slot_of(tid, slot);
        if let Some(capability) = capability
            && let Object::MemoryRegion(region) = capability.object
        {
            let spent = crate::memory_region::usage(region).map_or(u64::MAX, |(spent, _)| spent);
            assert!(
                held < MAXIMUM_REGIONS_HELD,
                "login holds more than {MAXIMUM_REGIONS_HELD} regions"
            );
            regions[held] = (slot, region, spent);
            spans[held] = crate::memory_region::region_bounds(region).unwrap_or((0, 0));
            held += 1;
        }
    }
    for (entry, tables) in regions.iter_mut().zip(scratch_tables(tid, &spans[..held])) {
        entry.2 -= tables;
    }
    Census {
        occupied: sched::with_capability_table(tid, |table| table.used())
            .expect("login's thread is gone"),
        regions,
        held,
    }
}

/// For each of `spans`, how many page tables `tid`'s space built in `process_builder::SCRATCH_WINDOW`
/// were paid from it, read from the mapping log's table records.
///
/// A table is the payer's alone: a split child's span lies inside its parent's, and the parent
/// counts the whole child as spent once, so a table goes to the narrowest span holding it. Panics
/// past `SCRATCH_TABLE_PAGES`, more than the window can cost, so an exclusion that grew to hide
/// other pages fails here.
fn scratch_tables(
    tid: crate::thread::ThreadId,
    spans: &[(u64, u64)],
) -> [u64; MAXIMUM_REGIONS_HELD] {
    use process_builder::{SCRATCH_TABLE_PAGES, SCRATCH_WINDOW};
    let mut tables = [0; MAXIMUM_REGIONS_HELD];
    let root = sched::thread_space_root(tid).expect("login's thread is gone");
    crate::revoke::tables_built_within(
        root,
        SCRATCH_WINDOW.start()..SCRATCH_WINDOW.end(),
        |page| {
            let payer = spans
                .iter()
                .enumerate()
                .filter(|&(_, &(base, size))| page >= base && page - base < size)
                .min_by_key(|&(_, &(_, size))| size);
            if let Some((k, _)) = payer {
                tables[k] += 1;
            }
        },
    );
    let total: u64 = tables.iter().sum();
    assert!(
        total <= SCRATCH_TABLE_PAGES,
        "login's regions paid {total} scratch-window tables, more than the window's \
         {SCRATCH_TABLE_PAGES}"
    );
    tables
}

/// **`tables_built_within` reports the tables of the space it is asked about, in the range it is
/// asked about.** The one map of a fresh space builds that space's tables out of its own region, so
/// every table reported for the mapped address lies in that region, and a range without the address
/// reports none. Without this, an answer of nothing would leave `login`'s sweep comparing nothing
/// it excluded.
///
/// Name: provisional.
#[test_case]
fn the_tables_a_map_built_are_reported_for_its_own_space_and_range() {
    let region = crate::memory_region::create(16).expect("a region for the space");
    let name = user_address_space_create(region).expect("no address space");
    let root = user_address_space_root(name).expect("no root");
    let page = crate::memory_region::create(1).expect("a region for the page");
    let frame = crate::memory_region::retype_page(page).expect("a page to map");
    let va = 0x40_0000u64;
    let before = crate::memory_region::usage(region)
        .expect("the region is live")
        .0;
    user_address_space_map(
        name,
        va,
        frame,
        page_tables::Flags::user_data(),
        crate::revoke::PageMapSource::NoCapability,
    )
    .expect("the page maps");
    let after = crate::memory_region::usage(region)
        .expect("the region is live")
        .0;
    let (base, size) = crate::memory_region::region_bounds(region).expect("the region has bounds");
    let count = |vas| {
        let (mut inside, mut outside) = (0u64, 0u64);
        crate::revoke::tables_built_within(root, vas, |table| {
            if table >= base && table - base < size {
                inside += 1;
            } else {
                outside += 1;
            }
        });
        (inside, outside)
    };
    let built = count(va..va + page_tables::PAGE_SIZE);
    let elsewhere = count(va + page_tables::PAGE_SIZE..va + 2 * page_tables::PAGE_SIZE);

    let _ = sched::reclaim_region(region);
    crate::memory_region::destroy(page);

    assert!(built.0 > 0, "a first map reported no table of its own");
    assert_eq!(built.1, 0, "a table of some other space was reported");
    assert!(
        built.0 <= after - before,
        "more tables were reported than the map spent pages"
    );
    assert_eq!(
        elsewhere,
        (0, 0),
        "a range the map does not touch has a table"
    );
}

/// What `tid` holds in `slot`, read under the capability table's lock and nothing else.
fn slot_of(
    tid: crate::thread::ThreadId,
    slot: usize,
) -> Option<crate::capability_object::Capability> {
    sched::with_capability_table(tid, |table| table.get(slot as u64).ok())
        .expect("login's thread is gone")
}

/// One `LOGOUT` login as `bob`, then the front-door round trip that proves `login` is back at the
/// top of its loop, so whatever it does after answering the client has finished before anything is
/// counted. Returns the client's verdict.
///
/// `bob`, not `alice`: `login_tests`' schedule tests give `alice` a durable session on this
/// same `login`, and a `LOGOUT` login that reattached one would destroy that session's budget.
/// Nothing on this instance gives `bob` one.
fn one_login(cli: &'static [u8], w: &ls::Wiring) -> u64 {
    let r = ls::client(cli, w, ls::LOGOUT, BOB, BOB);
    if r[0] == ls::RPT_OK {
        // `login` sends the audit record after the capabilities; nothing it does after `OK`
        // retypes, so a run that reached `OK` always gets this far.
        let a = sched::ipc_receive(w.audit);
        assert_eq!(
            a[0],
            login_contract::ATTRIBUTED,
            "no attribution record followed a login"
        );
    }
    free_terminal(w);
    r[0]
}

/// The sweep. The headline of milestone 757.
///
/// Falsification: replayable `system_tests/falsifications/user.nth_retype_tests.login_gives_back_everything_when_any_retype_of_a_login_fails.patch`
#[test_case]
fn login_gives_back_everything_when_any_retype_of_a_login_fails() {
    if fs_service::fs_server_image().is_none() {
        crate::testing::skip!(fs_service::NO_FS_SERVER);
    }
    let Some(w) = wired() else {
        crate::testing::skip!("no virtio-rng device or no RedoxFS disk attached");
    };
    free_terminal(&w);
    let cli =
        program("login_test_client").expect("no login_test_client program in the initial ramdisk");

    // A clean login first, counted and not failed, so the census below is taken after `login` has
    // built whatever it builds once (a page table for the channel window, say) and every run after
    // it is compared against a steady state.
    retype_fault::arm(w.tid, u64::MAX);
    assert_eq!(
        one_login(cli, &w),
        ls::RPT_OK,
        "the uninjected login failed"
    );
    let clean = retype_fault::disarm();
    assert!(
        clean.seen > 0,
        "a whole login made no retype in login's thread"
    );
    let before = census(w.tid);

    let mut refused = 0u64;
    let mut n = 1;
    let steady = loop {
        assert!(
            n <= MAXIMUM_N,
            "login was still retyping at N = {MAXIMUM_N}; a clean login made {}",
            clean.seen
        );
        retype_fault::arm(w.tid, n);
        let verdict = one_login(cli, &w);
        let tally = retype_fault::disarm();
        let after = census(w.tid);
        if after != before {
            crate::println!("    login's table after failing retype {n}:");
            for slot in 0..crate::capability_object::CAPABILITY_TABLE_SLOTS {
                if let Some(capability) = slot_of(w.tid, slot) {
                    crate::println!("      slot {slot}: {:?}", capability.object);
                }
            }
            panic!(
                "failing login's retype {n} of {} (verdict {verdict:#x}) changed what login holds: \
                 a cleanup path kept a capability slot or a region's pages.\n  before: \
                 {before:?}\n  after:  {after:?}",
                tally.seen,
            );
        }
        if !tally.refused {
            // The run made fewer than N retypes: it was a whole login, and it must have worked.
            assert_eq!(
                verdict,
                ls::RPT_OK,
                "an uninjected login failed after the sweep"
            );
            break tally.seen;
        }
        refused += 1;
        assert!(
            verdict == ls::RPT_OK || verdict == ls::RPT_DENIED,
            "failing login's retype {n} was answered {verdict:#x}, neither OK nor DENIED",
        );
        n += 1;
    };
    // The first login builds what later ones reuse (a page table for its scratch window, say), so
    // it counts more retypes than the steady state the sweep runs in.
    crate::println!(
        "[nth retype] login: {} retypes in the first login, {steady} in a later one; failed each of \
         {refused} in turn and login kept nothing",
        clean.seen
    );
}

/// One of each method that takes pages out of a region, in order, and how many pages each takes:
/// `RETYPE` one page, `RETYPE_OBJECT` one page for a rendezvous, `SPLIT` a two-page child.
/// `(method, argument, pages)`; `RETYPE`'s argument `0` is one page, the way every caller asks.
const SCRIPT: [(u64, u64, u64); 3] = {
    use moho_abi::memory_region::{RETYPE, RETYPE_OBJECT, SPLIT};
    [
        (RETYPE, 0, 1),
        (RETYPE_OBJECT, moho_abi::object_type::RENDEZVOUS, 1),
        (SPLIT, 2, 2),
    ]
};

/// Run [`SCRIPT`] from a fresh region through the real handler, and give everything back. Returns
/// each call's answer and the pages the region had spent at the end.
fn run_script() -> ([Result<i64, moho_abi::Error>; 3], u64) {
    let mut trap = crate::arch::exceptions::TrapFrame::for_user_entry(0, 0, [0; 4]);
    let region = crate::memory_region::create(8).expect("a region to retype from");
    let slot = sched::grant(crate::capability_object::memory_region_root_capability(
        region,
    ))
    .expect("grant it");
    let answers =
        SCRIPT.map(|(method, a0, _)| crate::system_call::invoke(&mut trap, slot, method, a0, 0, 0));
    let spent = crate::memory_region::usage(region)
        .expect("the region is live")
        .0;
    for &answer in answers.iter().flatten() {
        // The split child goes first: a parent with a live child is not reclaimable.
        if let Ok(capability) = sched::current_capability(answer as u64)
            && let Object::MemoryRegion(child) = capability.object
        {
            crate::memory_region::destroy(child);
        }
        let _ = sched::delete_current_capability(answer as u64);
    }
    let _ = sched::delete_current_capability(slot);
    sched::reclaim_region(region).expect("the script's region did not reclaim");
    (answers, spent)
}

/// **The mechanism, on every architecture, with no service in the way.** For each N, the Nth of
/// three retypes this thread makes is answered `OutOfMemory` and moves the region not at all, and
/// the other two succeed. Armed on some other thread, nothing fails and nothing is counted. This is
/// the half of milestone 757 that runs where `login`'s sweep skips (x86_64 attaches no RedoxFS disk
/// to the test boot), and it is what says the hook sits in all three spending functions.
///
/// Falsification: replayable `system_tests/falsifications/user.nth_retype_tests.the_nth_retype_fails_as_an_empty_region_would_and_no_other.patch`
#[test_case]
fn the_nth_retype_fails_as_an_empty_region_would_and_no_other() {
    let me = sched::current();
    let full: u64 = SCRIPT.iter().map(|&(_, _, pages)| pages).sum();
    for n in 1..=SCRIPT.len() as u64 {
        retype_fault::arm(me, n);
        let (answers, spent) = run_script();
        let tally = retype_fault::disarm();
        assert_eq!(
            tally,
            retype_fault::Tally {
                seen: SCRIPT.len() as u64,
                refused: true,
            },
            "arming retype {n} of {}",
            SCRIPT.len()
        );
        for (k, answer) in answers.iter().enumerate() {
            if k as u64 + 1 == n {
                assert_eq!(
                    *answer,
                    Err(moho_abi::Error::OutOfMemory),
                    "retype {n} was armed and was not refused"
                );
            } else {
                assert!(
                    answer.is_ok(),
                    "retype {} failed with {answer:?} when only retype {n} was armed",
                    k + 1
                );
            }
        }
        let refused_pages = SCRIPT[n as usize - 1].2;
        assert_eq!(
            spent,
            full - refused_pages,
            "failing retype {n} moved the region's watermark",
        );
    }

    // Some other thread armed: this one is neither failed nor counted. `NO_TID - 1` is not a live
    // thread; what matters is that it is not this one.
    retype_fault::arm(crate::cpu::NO_TID - 1, 1);
    let (answers, spent) = run_script();
    let tally = retype_fault::disarm();
    assert!(
        answers.iter().all(Result::is_ok),
        "a fault armed on another thread failed this one: {answers:?}"
    );
    assert_eq!(spent, full);
    assert_eq!(
        tally,
        retype_fault::Tally {
            seen: 0,
            refused: false,
        },
        "a fault armed on another thread counted this one's retypes",
    );
}
