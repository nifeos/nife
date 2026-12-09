//! **A ticket spinlock**: a taker draws the next ticket and waits until the lock serves that number,
//! so waiters enter in the order they arrived. The kernel's `InterruptSafeTicketLock`
//! (`kernel/src/sync.rs`) wraps it for `IPC_TABLES`, the lock every core's `schedule` takes; this
//! crate is only the exclusion, the order and the happens-before edge, written so loom can check
//! all three (the `interleavings` module; the README says what loom does not check).
//!
//! A test-and-set lock (`crates/test_and_set_lock`) lets whichever core reaches the flag first in
//! after a release win, and a core that releases and retakes in a loop usually wins, because the
//! line is already in its cache. A waiter can then lose every round. Here a release hands the lock
//! to the next ticket and to nobody else, so a waiter waits for at most the takers who drew before
//! it. OpenBSD's kernel lock is the same design (`__mp_lock`, `sys/kern/kern_lock.c`: a taker's
//! `atomic_inc_int_nv(&mpl->mpl_users)` draws the ticket, and the holder's release increments
//! `mpl_ticket`).
//!
//! # What it is, and what it is not
//!
//! It is a ticket spinlock: [`TicketLock::lock`] draws a ticket and spins until the lock serves it,
//! and the guard's drop serves the next. It is not reentrant: a second `lock` on the thread that
//! holds the lock spins forever. It does not poison: a panic while holding drops the guard, which
//! releases the lock and leaves the data as the panic left it. Its guard is `Send` when `T` is,
//! which `std`'s is not. It does not mask interrupts, which is the caller's business.
//!
//! # BUGS
//!
//! - A waiter whose turn comes while it is not running, such as a virtual CPU its hypervisor has
//!   descheduled, holds up every waiter behind it, where a test-and-set lock lets another waiter in.
//!   Linux's paravirtual spinlocks exist for this case; nothing here addresses it.
//! - Tickets are 32 bits and wrap. Two takers share a number only when 2^32 tickets are drawn while
//!   one of them waits, and [`TicketLock::try_lock`] can take a lock it should refuse only when the
//!   ticket count wraps all the way round between its two reads.
//! - Loom models C11, not aarch64, riscv64 or `x86_64`; a clean run is not a proof about the
//!   silicon (`nifeos/record:notes/interleaving.md`).
//! - [`TicketLock::force_unlock`] is outside the models: it exists to break a lock whose holder will
//!   never release it, which is a broken invariant by construction.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/ipc-tables-ticket-lock. `ticket_lock` is the
//! crate and package name: it says what the thing is, the name the literature and OpenBSD's
//! comments use, and crates.io holds no crate of that name. `TicketLock`, `TicketLockGuard` and
//! their methods take `crates/test_and_set_lock`'s spellings, which are `std::sync::Mutex`'s.

#![cfg_attr(not(test), no_std)]

// Under `--cfg loom` the counters and the cell are loom's, which record every access, so the model
// checker replays the lock under every interleaving and every reordering the C11 model permits.
// Under anything else they are the real ones and this crate is exactly what the kernel compiles.
// Nothing but `script/interleaving-check` sets the cfg.
#[cfg(not(loom))]
use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
#[cfg(not(loom))]
use core::sync::atomic::{AtomicU32, Ordering};

#[cfg(loom)]
use loom::cell::UnsafeCell;
#[cfg(loom)]
use loom::sync::atomic::{AtomicU32, Ordering};

/// A ticket spinlock holding a `T`. [`lock`](Self::lock) waits its turn;
/// [`try_lock`](Self::try_lock) takes the lock only when nobody holds or waits for it.
///
/// `T` may be unsized, as for `std::sync::Mutex`: a `&TicketLock<[u32; 3]>` coerces to a
/// `&TicketLock<[u32]>`, and only `new` and `into_inner` need the size.
///
/// `repr(C)` keeps the two counters at offsets 0 and 4, in one line, and the data after them. The
/// layout is an implementation choice, not part of the API.
///
/// # Examples
///
/// ```
/// use ticket_lock::TicketLock;
///
/// static HITS: TicketLock<u32> = TicketLock::new(0);
///
/// let other = std::thread::spawn(|| *HITS.lock() += 1);
/// *HITS.lock() += 1;
/// other.join().unwrap();
/// assert_eq!(*HITS.lock(), 2);
/// assert!(HITS.try_lock().is_some(), "every guard above was dropped at its statement's end");
/// ```
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/ipc-tables-ticket-lock.
#[repr(C)]
pub struct TicketLock<T: ?Sized> {
    /// The ticket the next taker draws. Every taker writes it, with one atomic add.
    next: AtomicU32,
    /// The ticket allowed in. Only the holder writes it, at its release.
    serving: AtomicU32,
    data: UnsafeCell<T>,
}

// SAFETY: the counters give one guard at a time the data, so sharing the lock between threads moves
// the `T` between them and never shares it; that needs `T: Send`, as for `std::sync::Mutex`. The
// claim is the loom models' (`interleavings` below): no two guards' accesses go unordered.
unsafe impl<T: ?Sized + Send> Sync for TicketLock<T> {}

/// The lock, held. Dropping it serves the next ticket with a Release store.
///
/// The `PhantomData` makes the guard `Sync` only when `T` is, since a shared guard shares the `T`,
/// and `Send` only when `T` is.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/ipc-tables-ticket-lock.
#[must_use = "dropping the guard releases the lock at once"]
pub struct TicketLockGuard<'a, T: ?Sized> {
    lock: &'a TicketLock<T>,
    /// The ticket this guard holds, which `serving` names until its drop serves the next one.
    ticket: u32,
    _data: PhantomData<&'a mut T>,
}

/// The pointer a guard reads through. Under loom the cell records the access, so a read that no
/// happens-before edge orders against another guard's write fails the model.
#[inline(always)]
fn read<T: ?Sized>(cell: &UnsafeCell<T>) -> *const T {
    #[cfg(not(loom))]
    let p = cell.get();
    #[cfg(loom)]
    let p = cell.with(|p| p);
    p
}

/// The pointer a guard writes through; the write twin of `read`.
#[inline(always)]
fn write<T: ?Sized>(cell: &UnsafeCell<T>) -> *mut T {
    #[cfg(not(loom))]
    let p = cell.get();
    #[cfg(loom)]
    let p = cell.with_mut(|p| p);
    p
}

/// One spin-wait step. Loom needs an explicit yield to know the loop waits on another thread; the
/// kernel wants the architectural pause hint.
#[inline(always)]
fn pause() {
    #[cfg(not(loom))]
    core::hint::spin_loop();
    #[cfg(loom)]
    loom::thread::yield_now();
}

impl<T> TicketLock<T> {
    /// An unlocked lock holding `value`.
    ///
    /// `const` off the loom path so a kernel static can hold one. Loom's atomics and cells have no
    /// const constructor, which is why this is written twice; the kernel only compiles this one.
    ///
    /// Name: provisional, minted 2026-12-08 (UTC) by lane/ipc-tables-ticket-lock.
    #[cfg(not(loom))]
    pub const fn new(value: T) -> Self {
        Self {
            next: AtomicU32::new(0),
            serving: AtomicU32::new(0),
            data: UnsafeCell::new(value),
        }
    }

    /// An unlocked lock holding `value`. See the `const` twin above for why there are two.
    ///
    /// Name: provisional, minted 2026-12-08 (UTC) by lane/ipc-tables-ticket-lock.
    #[cfg(loom)]
    pub fn new(value: T) -> Self {
        Self {
            next: AtomicU32::new(0),
            serving: AtomicU32::new(0),
            data: UnsafeCell::new(value),
        }
    }

    /// The data, consuming the lock.
    ///
    /// Name: provisional, in the standard library's spelling and meaning (`Mutex::into_inner`).
    pub fn into_inner(self) -> T {
        self.data.into_inner()
    }
}

impl<T: ?Sized> TicketLock<T> {
    /// **Take the lock**: draw a ticket and spin until the lock serves it. Returns only holding it.
    ///
    /// A taker waits for exactly the takers that drew before it, each for one critical section.
    ///
    /// Name: provisional, minted 2026-12-08 (UTC) by lane/ipc-tables-ticket-lock.
    #[inline(always)]
    pub fn lock(&self) -> TicketLockGuard<'_, T> {
        let ticket = self.draw();
        self.wait_for(ticket)
    }

    /// **Take the lock as [`lock`](Self::lock) does, calling `queued` once this taker holds its
    /// place in line**: after it draws its ticket and before it waits. Every taker `queued` sees
    /// enter before this one drew before it.
    ///
    /// For a caller that measures its own wait from the moment it joined the queue, such as a test
    /// that counts how many takers entered ahead of it. Counted from before the call instead, the
    /// count also holds every taker that entered while this one was interrupted or descheduled on
    /// its way to the draw, which the lock's order does not cover.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/ipc-tables-ticket-lock.
    #[inline(always)]
    pub fn lock_queued(&self, queued: impl FnOnce()) -> TicketLockGuard<'_, T> {
        let ticket = self.draw();
        queued();
        self.wait_for(ticket)
    }

    /// **Take the lock only if nobody holds it or waits for it.** [`None`] means another taker held
    /// a ticket at some moment during the call.
    ///
    /// Name: provisional, minted 2026-12-08 (UTC) by lane/ipc-tables-ticket-lock.
    #[inline(always)]
    pub fn try_lock(&self) -> Option<TicketLockGuard<'_, T>> {
        // Acquire pairs with the release that set `serving`, as `wait_for`'s does. The
        // compare-exchange then draws that same ticket only if nobody drew it first, so it orders
        // nothing itself.
        let serving = self.serving.load(Ordering::Acquire);
        self.next
            .compare_exchange(
                serving,
                serving.wrapping_add(1),
                Ordering::Relaxed,
                Ordering::Relaxed,
            )
            .is_ok()
            // `then`, not `then_some`: a guard built eagerly on the refused path would release a
            // lock it never held when dropped.
            .then(|| self.guard(serving))
    }

    /// Release the lock, whoever holds it, with the same Release store the guard's drop makes: the
    /// next ticket is served.
    ///
    /// # Safety
    ///
    /// For a panic or fault path only. Whatever the holder was doing is half-finished, and if the
    /// holder's guard is still live, two guards can now reach the data at once. Called when nobody
    /// holds the lock, it admits a later ticket while an earlier one is still queued, and two
    /// takers can then hold it together.
    ///
    /// Name: provisional, minted 2026-12-08 (UTC) by lane/ipc-tables-ticket-lock.
    pub unsafe fn force_unlock(&self) {
        self.serve_after(self.serving.load(Ordering::Relaxed), Ordering::Release);
    }

    /// The data, through exclusive access to the lock. No counter is read, because `&mut self`
    /// already means nobody else holds the lock. Not available under `--cfg loom`, whose cell's
    /// `get_mut` hands out a tracked pointer rather than a reference.
    ///
    /// Name: provisional, in the standard library's spelling and meaning (`Mutex::get_mut`).
    #[cfg(not(loom))]
    pub fn get_mut(&mut self) -> &mut T {
        self.data.get_mut()
    }

    /// Draw the next ticket. Relaxed: the ticket orders the takers, and the edge to the previous
    /// holder is `wait_for`'s Acquire. Separate from `wait_for` so the order model can see which
    /// ticket each taker drew.
    #[inline(always)]
    fn draw(&self) -> u32 {
        self.next.fetch_add(1, Ordering::Relaxed)
    }

    /// Spin until the lock serves `ticket`, then hold it.
    #[inline(always)]
    fn wait_for(&self, ticket: u32) -> TicketLockGuard<'_, T> {
        // Acquire pairs with the previous holder's Release store in `serve_after`.
        while self.serving.load(Ordering::Acquire) != ticket {
            pause();
        }
        self.guard(ticket)
    }

    #[inline(always)]
    fn guard(&self, ticket: u32) -> TicketLockGuard<'_, T> {
        TicketLockGuard {
            lock: self,
            ticket,
            _data: PhantomData,
        }
    }

    /// Serve the ticket after `ticket`, the holder's own, with its ordering as a parameter only so
    /// the falsification model can run this crate's own lock with it Relaxed. Every caller outside
    /// that model passes Release.
    ///
    /// Only the holder writes `serving`, so a store suffices where an atomic add would also do. The
    /// guard carries its ticket for this store rather than loading `serving` back: on aarch64 that
    /// keeps the release to an add and a store-release, where the load made it three instructions.
    #[inline(always)]
    fn serve_after(&self, ticket: u32, ordering: Ordering) {
        self.serving.store(ticket.wrapping_add(1), ordering);
    }
}

impl<T: Default> Default for TicketLock<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T> From<T> for TicketLock<T> {
    fn from(value: T) -> Self {
        Self::new(value)
    }
}

/// Prints through `try_lock`, so a debug print never spins: a held lock prints `<locked>`.
impl<T: ?Sized + core::fmt::Debug> core::fmt::Debug for TicketLock<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.try_lock() {
            Some(guard) => f
                .debug_struct("TicketLock")
                .field("data", &&*guard)
                .finish(),
            None => f.write_str("TicketLock { data: <locked> }"),
        }
    }
}

impl<T: ?Sized + core::fmt::Debug> core::fmt::Debug for TicketLockGuard<'_, T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Debug::fmt(&**self, f)
    }
}

impl<T: ?Sized + core::fmt::Display> core::fmt::Display for TicketLockGuard<'_, T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Display::fmt(&**self, f)
    }
}

impl<T: ?Sized> Drop for TicketLockGuard<'_, T> {
    #[inline(always)]
    fn drop(&mut self) {
        // Release: publish everything this holder wrote to the next holder's Acquire.
        self.lock.serve_after(self.ticket, Ordering::Release);
    }
}

impl<T: ?Sized> Deref for TicketLockGuard<'_, T> {
    type Target = T;
    #[inline(always)]
    fn deref(&self) -> &T {
        // SAFETY: this guard exists only after `wait_for` saw `serving` equal its ticket, or
        // `try_lock` drew the ticket `serving` named, and nothing advances `serving` before this
        // guard's drop, so no other guard can reach the data until the Release store there;
        // `&self` ties the borrow to the guard. Checked by the loom models (`interleavings`
        // below), not assumed.
        unsafe { &*read(&self.lock.data) }
    }
}

impl<T: ?Sized> DerefMut for TicketLockGuard<'_, T> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: as for `deref` directly above, and `&mut self` makes this borrow the guard's only
        // one.
        unsafe { &mut *write(&self.lock.data) }
    }
}

// --- The ordinary host tests -----------------------------------------------------------------
//
// What each call means, and one run of real threads in arrival order. The interleavings are the
// loom module below.
#[cfg(test)]
#[cfg(not(loom))]
mod tests {
    use std::sync::Arc;
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::thread;
    use std::time::Duration;

    use super::*;

    /// Every body runs on a worker with a deadline: `lock` spins until it is served, so a mutant
    /// that breaks the release would hang the suite rather than fail it.
    fn bounded(what: &str, body: impl FnOnce() + Send + 'static) {
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            body();
            let _ = sender.send(());
        });
        match receiver.recv_timeout(Duration::from_secs(5)) {
            Ok(()) => {}
            Err(RecvTimeoutError::Disconnected) => {
                panic!("{what}: the body panicked; its own message is above")
            }
            Err(RecvTimeoutError::Timeout) => panic!("{what}: the lock was never released"),
        }
    }

    #[test]
    fn the_standard_methods_read_and_move_the_data() {
        let mut lock = TicketLock::from(3u32);
        *lock.get_mut() += 1;
        assert_eq!(*lock.lock(), 4);
        assert_eq!(lock.into_inner(), 4);
        assert_eq!(*TicketLock::<u32>::default().lock(), 0);
    }

    #[test]
    fn a_lock_around_a_slice_hands_out_the_slice() {
        let lock: &TicketLock<[u32]> = &TicketLock::new([1, 2, 3]);
        lock.lock()[1] = 5;
        assert_eq!(&*lock.lock(), &[1, 5, 3]);
        assert_eq!(format!("{lock:?}"), "TicketLock { data: [1, 5, 3] }");
    }

    #[test]
    fn debug_prints_the_data_when_free_and_does_not_spin_when_held() {
        let lock = TicketLock::new(7u32);
        assert_eq!(format!("{lock:?}"), "TicketLock { data: 7 }");
        let guard = lock.lock();
        assert_eq!(format!("{lock:?}"), "TicketLock { data: <locked> }");
        assert_eq!(format!("{guard:?} {guard}"), "7 7");
    }

    #[test]
    fn a_held_lock_refuses_try_lock_and_its_drop_releases_it() {
        bounded("a held lock refuses try_lock", || {
            let lock = TicketLock::new(7u32);
            let guard = lock.lock();
            assert_eq!(*guard, 7);
            assert!(
                lock.try_lock().is_none(),
                "a held lock let a second guard in"
            );
            drop(guard);
            assert!(
                lock.try_lock().is_some(),
                "the guard's drop did not release"
            );
        });
    }

    #[test]
    fn a_refused_try_lock_draws_no_ticket_and_does_not_release_the_holder() {
        bounded("a refused try_lock draws nothing", || {
            let lock = TicketLock::new(());
            let held = lock.lock();
            drop(lock.try_lock());
            assert!(
                lock.try_lock().is_none(),
                "dropping a refusal released a lock it never held"
            );
            drop(held);
            // A refusal that drew a ticket would leave the lock serving a ticket nobody holds, and
            // this `lock` would wait for it forever.
            drop(lock.lock());
        });
    }

    #[test]
    fn writes_through_the_guard_reach_the_next_guard() {
        bounded("writes reach the next guard", || {
            let lock = TicketLock::new(0u32);
            *lock.lock() += 1;
            *lock.try_lock().expect("free after the drop") += 1;
            assert_eq!(*lock.lock(), 2);
        });
    }

    #[test]
    fn force_unlock_releases_a_lock_whose_guard_is_gone() {
        bounded("force_unlock releases", || {
            let lock = TicketLock::new(0u32);
            core::mem::forget(lock.lock());
            assert!(lock.try_lock().is_none());
            // SAFETY: the only guard was forgotten, so nothing else can reach the data.
            unsafe { lock.force_unlock() };
            assert!(lock.try_lock().is_some());
        });
    }

    #[test]
    fn the_ticket_count_wraps_without_losing_the_lock() {
        bounded("the count wraps", || {
            let lock = TicketLock::new(0u32);
            lock.next.store(u32::MAX, Ordering::Relaxed);
            lock.serving.store(u32::MAX, Ordering::Relaxed);
            *lock.lock() += 1;
            *lock.lock() += 1;
            assert_eq!(lock.serving.load(Ordering::Relaxed), 1);
            assert_eq!(*lock.try_lock().expect("free after the wrap"), 2);
        });
    }

    /// **Real threads enter in ticket order.** The main thread holds the lock while three threads
    /// draw tickets one after another, then releases; each records its ticket inside, and the
    /// record must come out in ticket order. A test-and-set lock gives no such order.
    #[test]
    fn waiting_threads_enter_in_the_order_they_drew() {
        bounded("waiters enter in order", || {
            let lock = Arc::new(TicketLock::new(Vec::new()));
            let held = lock.lock();
            let waiters: Vec<_> = (1..=3u32)
                .map(|expected| {
                    let mine = Arc::clone(&lock);
                    let handle = thread::spawn(move || {
                        let ticket = mine.draw();
                        mine.wait_for(ticket).push(ticket);
                    });
                    // The next waiter starts only once this one has drawn.
                    while lock.next.load(Ordering::Relaxed) != expected + 1 {
                        thread::yield_now();
                    }
                    handle
                })
                .collect();
            drop(held);
            for w in waiters {
                w.join().unwrap();
            }
            assert_eq!(*lock.lock(), [1, 2, 3]);
        });
    }

    #[test]
    fn lock_queued_calls_queued_once_after_the_draw_and_before_the_wait() {
        bounded("lock_queued calls queued in line", || {
            let lock = Arc::new(TicketLock::new(0u32));
            let held = lock.lock();
            let (sender, receiver) = mpsc::channel();
            let mine = Arc::clone(&lock);
            let waiter = thread::spawn(move || {
                let mut calls = 0;
                let mut guard = mine.lock_queued(|| {
                    calls += 1;
                    // Drawn: the held lock's ticket 0 and this one, 1. Not yet served.
                    sender
                        .send((
                            mine.next.load(Ordering::Relaxed),
                            mine.serving.load(Ordering::Relaxed),
                        ))
                        .unwrap();
                });
                *guard += 1;
                calls
            });
            assert_eq!(
                receiver.recv().unwrap(),
                (2, 0),
                "queued ran before the draw, or after the wait"
            );
            assert_eq!(*held, 0, "the waiter entered while the lock was held");
            drop(held);
            assert_eq!(waiter.join().unwrap(), 1, "queued ran other than once");
            assert_eq!(*lock.lock(), 1);
        });
    }
}

// --- The loom models -------------------------------------------------------------------------
#[cfg(test)]
#[cfg(loom)]
mod interleavings {
    //! Every interleaving of two and three threads taking the lock, and every reordering C11
    //! permits within them. Run with `script/interleaving-check`.
    //!
    //! The data inside the lock is a loom cell read and written only through the guard, so an
    //! execution in which two guards' accesses go unordered fails the run: that is exclusion and
    //! the happens-before edge in one property. Each taker also appends the ticket it drew, and the
    //! list must come out in ticket order: that is the arrival order this lock exists for. A second
    //! cell outside the lock, written before the release and read after the next acquire, is the
    //! edge the kernel leans on.

    use loom::cell::UnsafeCell;
    use loom::sync::Arc;
    use loom::thread;

    use super::*;

    /// Non-vacuity: a real atomic that accumulates across every execution loom runs, so the
    /// harness can assert afterwards that the interesting branch was reached at all. See
    /// `nifeos/record:notes/verification.md`'s non-vacuity section.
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

    /// The body of a contention model: `takers` threads each draw a ticket, wait for it, and append
    /// it to the list inside the lock. `seen[i]` marks that some taker found `i` entries already
    /// there, and `out_of_draw_order` that some execution had a taker draw before another that
    /// reached the lock's code first, so the order checked is not just spawn order. The model's own
    /// thread is one of the takers, so loom searches `takers` threads and no more.
    fn contend(takers: usize, seen: &'static [Reached]) -> impl Fn() + Sync + Send + 'static {
        fn take(lock: &TicketLock<Vec<u32>>) -> usize {
            let ticket = lock.draw();
            let mut guard = lock.wait_for(ticket);
            let found = guard.len();
            guard.push(ticket);
            found
        }

        move || {
            let lock = Arc::new(TicketLock::new(Vec::new()));
            let others: Vec<_> = (1..takers)
                .map(|_| {
                    let lock = Arc::clone(&lock);
                    thread::spawn(move || take(&lock))
                })
                .collect();
            seen[take(&lock)].mark();
            for h in others {
                seen[h.join().unwrap()].mark();
            }
            let entered = lock.lock().clone();
            let in_ticket_order: Vec<u32> = (0..takers as u32).collect();
            assert_eq!(
                entered, in_ticket_order,
                "takers entered out of the order they drew, or an update was lost"
            );
        }
    }

    /// **Two takers never hold the lock at once**, the second sees the first's write, and they
    /// enter in the order they drew.
    #[test]
    fn two_takers_are_exclusive_ordered_and_in_ticket_order() {
        static SEEN: [Reached; 2] = [Reached::new(), Reached::new()];
        loom::model(contend(2, &SEEN));
        SEEN[0].assert("a taker that went first");
        SEEN[1].assert("a taker that went second, after the first's release");
    }

    /// **The three-taker model's preemption bound**, as `crates/test_and_set_lock`'s: at two, loom
    /// stops at its branch limit on executions in which waiters yield to each other while the
    /// holder never runs, loom's limit on spin-wait loops rather than a fault in the lock.
    const PREEMPTIONS: usize = 1;

    /// **Three takers never hold the lock at once**, each sees every earlier holder's write, and
    /// they enter in the order they drew.
    #[test]
    fn three_takers_are_exclusive_ordered_and_in_ticket_order() {
        static SEEN: [Reached; 3] = [Reached::new(), Reached::new(), Reached::new()];
        let mut model = loom::model::Builder::new();
        model.preemption_bound = Some(PREEMPTIONS);
        model.check(contend(3, &SEEN));
        SEEN[0].assert("a taker that went first");
        SEEN[1].assert("a taker that went second");
        SEEN[2].assert("a taker that went third, after two releases");
    }

    /// **A held lock refuses `try_lock`**, a refused `try_lock` leaves the holder holding, and a
    /// `try_lock` that wins excludes the other taker as `lock` does.
    #[test]
    fn try_lock_refuses_while_another_guard_holds() {
        static REFUSED: Reached = Reached::new();
        static RAN: Reached = Reached::new();

        loom::model(|| {
            let lock = Arc::new(TicketLock::new(0u32));
            let attempt = {
                let lock = Arc::clone(&lock);
                thread::spawn(move || {
                    if let Some(mut guard) = lock.try_lock() {
                        RAN.mark();
                        *guard += 1;
                    } else {
                        REFUSED.mark();
                    }
                })
            };
            *lock.lock() += 1;
            attempt.join().unwrap();
            let n = *lock.lock();
            assert!(n == 1 || n == 2, "count {n}");
        });

        REFUSED.assert("a try_lock refused because the other thread held the lock");
        RAN.assert("a try_lock that won");
    }

    /// A write outside the lock, made before the release, and read by the next holder only when
    /// the lock's data says it was made. `unlock` is the release store's ordering.
    fn publish_through_the_lock(unlock: Ordering) {
        let shared = Arc::new((TicketLock::new(false), UnsafeCell::new(0u32)));
        let writer = {
            let shared = Arc::clone(&shared);
            thread::spawn(move || {
                let (lock, payload) = &*shared;
                // SAFETY: the reader touches the payload only after seeing `true` under the lock,
                // which this thread stores after this write; the lock's edge orders the two.
                payload.with_mut(|p| unsafe { *p = 7 });
                let mut guard = lock.lock();
                *guard = true;
                // The release, with the ordering under test: the guard is forgotten and the
                // crate's own `serve_after` makes the store its drop would have made.
                let ticket = guard.ticket;
                core::mem::forget(guard);
                lock.serve_after(ticket, unlock);
            })
        };
        let (lock, payload) = &*shared;
        if *lock.lock() {
            // SAFETY: see the write above. With a Relaxed `unlock` this read is the unsound half
            // of a deliberate counterexample, and loom is expected to say so.
            payload.with(|p| assert_eq!(unsafe { *p }, 7));
        }
        writer.join().unwrap();
    }

    /// **The happens-before edge**: what a holder wrote before its release, even outside the lock,
    /// is visible to the next holder.
    #[test]
    fn a_release_publishes_what_the_holder_wrote_before_it() {
        loom::model(|| publish_through_the_lock(Ordering::Release));
    }

    /// **The falsification.** The same model with the crate's release store Relaxed must fail.
    ///
    /// If this test ever stops panicking, either loom has stopped modeling the C11 relaxed
    /// ordering or the harness above has stopped depending on the release.
    #[test]
    #[should_panic(expected = "Causality violation")]
    fn a_relaxed_release_publishes_nothing() {
        loom::model(|| publish_through_the_lock(Ordering::Relaxed));
    }
}
