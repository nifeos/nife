//! **What a test-boot service holds, and the one call that hands it back.**
//!
//! A test boot has one pool of frames, and a service a test builds keeps every frame it was given
//! until the machine stops unless something hands them back. A [`Holding`] remembers the threads
//! and regions the kernel handed a service, and spends the existing verbs of DECISIONS §16 (object
//! revocation) on them in the order that works: arm the kill, reclaim the regions, wait for the
//! threads. It adds no system call and no kernel object. See nifeos/record:notes/frames.md and
//! nifeos/record:notes/user-address-spaces.md.
//!

//! # BUGS
//!
//! - A service parked in `RECEIVE` on an endpoint outside every region it names cannot be ended:
//!   §16's kill is spent by `schedule()`, which a blocked thread never reaches. `release` says so.
//! - `release` is destructive: its first `reclaim_region` arms kills, so it cannot ask whether a
//!   service is idle (`reclaim_region`'s own BUGS).
//! - A holding names what the kernel handed out, not memory the process reached another way.
//!
//! Name: provisional (this lane, 2026-08-16). `Holding` is a noun and says what the thing is:
//! what a service holds. It is deliberately *not* `Lease`, which reads better in the abstract and
//! would collide head-on with the DHCP lease this file's biggest caller talks about on every other
//! line (`nifeos/record:notes/net.md`). Crate, module and type names are
//! an architect's call; expect this one to change.

use crate::sched;
use crate::thread::ThreadId;

/// The most threads one holding covers. The widest service this boot builds holds two (a
/// `net_stack` and its socket client), and four keeps margin. A fifth panics rather than dropping
/// one silently. Raise this and [`MAXIMUM_REGIONS`] together: each client costs one thread, one
/// region before death and two after.
const MAXIMUM_THREADS: usize = 4;

/// The most untyped regions one holding covers, in **each** phase. The widest service holds two
/// endpoint regions before death and four after it, and eight keeps [`MAXIMUM_THREADS`]'s margin. A
/// ninth panics rather than leaking memory that looks reclaimed.
const MAXIMUM_REGIONS: usize = 8;

/// Wait for one step of a teardown to land, or say what did not.
///
/// A killed thread becomes a corpse at **its own core's** next timer tick and keeps its name until
/// that core has reaped it. So the wait counts ticks taken by every online core, not wall clock: a
/// core the host does not run cannot finish a reap, and the counter keeps going meanwhile
/// (nifeos/record:notes/load-sensitive-assertions.md). A service that is stuck while every core
/// runs reports `false` after two seconds of ticks on each. The printed budget says when it was the
/// counter's backstop that ended the wait instead.
#[cfg(any(test, feature = "system_tests"))]
fn lands(what: core::fmt::Arguments<'_>, done: impl FnMut() -> bool) -> bool {
    let Err(budget) = crate::testing::wait_on_every_core(done) else {
        return true;
    };
    crate::println!("holding: {what}; {budget}");
    false
}

/// Wait for one step of a teardown to land, or say what did not, in a boot without the test harness
/// and so without its tick budget: twenty seconds of the counter, the length of that budget's
/// backstop, with a last look after them.
#[cfg(not(any(test, feature = "system_tests")))]
fn lands(what: core::fmt::Arguments<'_>, mut done: impl FnMut() -> bool) -> bool {
    let deadline = crate::arch::timer::now() + 20 * crate::arch::timer::frequency();
    while crate::arch::timer::now() < deadline {
        if done() {
            return true;
        }
        sched::yield_now();
    }
    if done() {
        return true;
    }
    crate::println!("holding: {what}; twenty seconds of the counter");
    false
}

/// Reclaim one region, retrying until it lands.
///
/// The retry is the mechanism, not politeness: the first pass is what **arms** §16's kill on a live
/// resident, and only a later pass can find it converted. `force_kill_tests` proves the same loop on
/// a runaway.
fn reclaim(region: u64) -> bool {
    let back = lands(format_args!("region {region:#x} still refuses"), || {
        sched::reclaim_region(region).is_ok()
    });
    if !back {
        // First, since the next refusal anywhere replaces it.
        #[cfg(feature = "system_tests")]
        crate::println!(
            "holding: the last refusal was {:?}",
            sched::last_reclaim_refusal()
        );
        sched::dump_threads();
    }
    back
}

/// Wait for one thread's name to stop resolving.
fn is_gone(tid: ThreadId) -> bool {
    let gone = lands(format_args!("thread {tid:#x} is still present"), || {
        !sched::is_thread_present(tid)
    });
    if !gone {
        sched::dump_threads();
    }
    gone
}

/// A service's memory, remembered so it can be handed back. See the module note.
///
/// The `add_*` methods mutate rather than consuming and returning `self`: a consuming builder copies
/// this 320-byte value per link at `opt-level=0`, which put `start_net_std`'s frame past the 4 KiB
/// guard page under every kernel thread stack (nifeos/record:notes/stack-high-water.md).
pub struct Holding {
    threads: [Option<ThreadId>; MAXIMUM_THREADS],
    regions: [Option<u64>; MAXIMUM_REGIONS],
    after: [Option<u64>; MAXIMUM_REGIONS],
}

impl Holding {
    pub const fn new() -> Self {
        Holding {
            threads: [None; MAXIMUM_THREADS],
            regions: [None; MAXIMUM_REGIONS],
            after: [None; MAXIMUM_REGIONS],
        }
    }

    /// Remember a thread this service runs, so [`release`](Self::release) can end it.
    ///
    /// # Panics
    /// If more than [`MAXIMUM_THREADS`] are added, because a silently dropped thread is a leak that
    /// looks like a fix.
    pub fn add_thread(&mut self, tid: ThreadId) {
        let slot = self
            .threads
            .iter_mut()
            .find(|s| s.is_none())
            .expect("a holding holds at most MAXIMUM_THREADS threads");
        *slot = Some(tid);
    }

    /// Remember an untyped region the kernel carved for this service, to be reclaimed **while the
    /// service's threads still exist**. That is the ordinary case and it is the phase that does the
    /// waking: reclaiming a region removes the endpoints inside it and aborts whoever is blocked on
    /// them, which is how a service parked in `RECEIVE` becomes schedulable enough to die.
    ///
    /// Regions are reclaimed in the order they were added, which matters when one was `SPLIT` from
    /// another: the child must go first, because a parent with live children refuses.
    ///
    /// # Panics
    /// If more than [`MAXIMUM_REGIONS`] are added; see [`add_thread`](Self::add_thread).
    pub fn add_region(&mut self, region: u64) {
        let slot = self
            .regions
            .iter_mut()
            .find(|s| s.is_none())
            .expect("a holding holds at most MAXIMUM_REGIONS regions");
        *slot = Some(region);
    }

    /// Remember a region that may only be reclaimed **once every thread is gone**: memory a live
    /// thread is standing on, such as a process's stack.
    ///
    /// Stack pages arrive through `Spawn::maps`, and freeing their region while the thread still runs
    /// hands its live stack to the allocator: a use-after-free with a window of one timer tick, not a
    /// fault.
    ///
    /// # Panics
    /// If more than [`MAXIMUM_REGIONS`] are added; see [`add_thread`](Self::add_thread).
    pub fn add_region_after_death(&mut self, region: u64) {
        let slot = self
            .after
            .iter_mut()
            .find(|s| s.is_none())
            .expect("a holding holds at most MAXIMUM_REGIONS after-death regions");
        *slot = Some(region);
    }

    /// **Hand it all back.** Arm the kill on every thread, reclaim every region (retrying, because
    /// the first pass is what arms the kill on residents), then wait for the threads to actually go.
    ///
    /// Returns whether everything came back. A `false` is worth asserting on in a test: it means a
    /// service outlived its holding, which is the leak this type exists to remove, and a caller that
    /// ignores it has an instrument that reports success either way.
    ///
    /// Each region and thread is waited for on its own, and the first that does not come back ends
    /// the call, after printing which it was.
    pub fn release(&self) -> bool {
        // Arm first, so that a thread woken by the region reclaim below is already doomed and
        // cannot get further work done with capabilities that are about to go stale.
        for tid in self.threads.iter().flatten() {
            sched::kill_thread(*tid);
        }

        // Then, after the regions, wait for the threads, because a thread's own address space (and
        // the region behind it) is freed by the `Drop` chain at reap, and the frame ledger reads the
        // count right after this returns. Waiting for the name to stop resolving is what makes that
        // reading honest. Last comes the memory a live thread was standing on
        // (`add_region_after_death`), which is why a thread that did not go ends the call.
        self.regions.iter().flatten().all(|r| reclaim(*r))
            && self.threads.iter().flatten().all(|t| is_gone(*t))
            && self.after.iter().flatten().all(|r| reclaim(*r))
    }

    /// [`release`](Self::release), and fail the run if anything did not come back.
    ///
    /// The form every test should use, because the alternative is an instrument that reports success
    /// either way. `what` names the service, so the failure says which one outlived its holding
    /// rather than only that something did.
    pub fn release_or_fail(&self, what: &str) {
        assert!(
            self.release(),
            "{what} could not hand its memory back. A thread it started is still alive, or a region \
             still refuses: a service blocked on an endpoint that is not in any region this holding \
             names cannot be woken, and so cannot spend the kill (see this module's BUGS). Unless \
             the `holding:` line above says the backstop ended the wait, this is the leak rather than \
             a flake. Left alone it takes the boot's free frames down until an \
             innocent later test fails as Unmappable(OutOfPageFrames); nifeos/record:notes/frames.md.",
        );
    }
}
