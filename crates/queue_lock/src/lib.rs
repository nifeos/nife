//! **A queue spinlock whose waiters park**: each taker joins a line with one swap and waits on the
//! taker ahead of it, first spinning for a bounded number of steps, then parking until that taker's
//! release wakes it. Waiters enter in the order they joined. The kernel's `InterruptSafeQueueLock`
//! (`kernel/src/sync.rs`) wraps it for `IPC_TABLES` and supplies the park and the wake; this crate
//! is the exclusion, the order, the happens-before edge and the wake-up handshake, written so loom
//! can check all four (the `interleavings` module; the README says what loom does not check).
//!
//! It is the CLH (Craig, Landin and Hagersten) lock of 1993, in the form seL4's kernel lock uses
//! (`src/smp/lock.c`, `clh_lock_acquire`): one node per slot plus one, each taker spins on its
//! predecessor's node, and a release writes its own node and then takes the predecessor's node for
//! its next turn. A release is one store, a take is one swap, and every waiter spins on a different
//! cache line, where a ticket lock (`crates/ticket_lock`) has every waiter spin on one counter.
//!
//! # Parking
//!
//! A waiter that has spun [`Parking::spin_limit`] steps asks [`Parking::can_park`], and if allowed
//! writes its slot into its predecessor's node and calls [`Parking::park`], which returns when woken
//! or spuriously. A release that finds a slot written in its node calls [`Parking::wake`] on it.
//! Each side does a store, a sequentially consistent fence and a load (Dekker's handshake): the
//! waiter writes `parked` and reads `locked`, the releaser writes `locked` and reads `parked`, and
//! the fences forbid both reads missing both writes, so no waiter parks after the release that
//! should wake it has looked (checked in `interleavings`, with a falsification).
//!
//! # What it is, and what it is not
//!
//! Every taker names its slot, an index below `SLOTS` that no other taker uses while it waits or
//! holds; the kernel passes its core's id with interrupts masked. That is why [`QueueLock::lock`]
//! is `unsafe`. It is not reentrant. It has no `try_lock`, because a taker that has joined the line
//! cannot leave it. It does not poison, and it does not mask interrupts.
//!
//! # BUGS
//!
//! - A waiter whose turn comes while it is not running holds up every waiter behind it, as in a
//!   ticket lock. A parked waiter leaves its virtual CPU idle for the hypervisor to reuse, but a
//!   waiter descheduled while spinning is still in line.
//! - Loom models C11, not aarch64, riscv64 or `x86_64` (`nifeos/record:notes/interleaving.md`).
//!
//! Name: provisional. `queue_lock`: the literature's name for the family CLH belongs to, where
//! `clh_lock` would be initials; no crate on crates.io has it. Considered `parking_queue_lock`,
//! longer for no gain. `QueueLock` and `QueueLockGuard` follow `crates/ticket_lock`.

#![cfg_attr(not(test), no_std)]

// Under `--cfg loom` the atomics, the fences and the cell are loom's, so the model checker replays
// the lock under every interleaving and every reordering the C11 model permits. Under anything
// else they are the real ones and this crate is exactly what the kernel compiles. Nothing but
// `script/interleaving-check` sets the cfg.
#[cfg(not(loom))]
use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
#[cfg(not(loom))]
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering, fence};

#[cfg(loom)]
use loom::cell::UnsafeCell;
#[cfg(loom)]
use loom::sync::atomic::{AtomicBool, AtomicUsize, Ordering, fence};

/// **How a waiter parks and how a release wakes it**, supplied by the code that owns the
/// processors: the kernel halts a core and wakes it with an inter-processor interrupt.
///
/// Name: provisional.
pub trait Parking {
    /// How many spin steps a waiter takes before it asks [`can_park`](Self::can_park). Zero asks at
    /// once.
    ///
    /// Name: provisional.
    fn spin_limit(&self) -> u32;

    /// Whether this waiter may park now. `false` keeps it spinning, one step at a time, asking
    /// again after each: for a machine with no wake that reaches a halted waiter, or a context in
    /// which the wake cannot arrive.
    ///
    /// Name: provisional.
    fn can_park(&self) -> bool;

    /// Wait until [`wake`](Self::wake) names this waiter's slot. May return early, for any reason
    /// or none: the lock checks again and parks again. A wake that arrives before the call must
    /// make it return, as an interrupt pending at a wait-for-interrupt instruction does.
    ///
    /// Name: provisional.
    fn park(&self);

    /// Wake the waiter in `slot`, which [`park`](Self::park) may or may not be in. A wake to a
    /// waiter that is not parked, or that has already entered, must be harmless: a release can
    /// read a slot from its node late, after that waiter has moved on.
    ///
    /// Name: provisional.
    fn wake(&self, slot: usize);
}

/// **Never park**: spin until the predecessor releases, as a plain CLH lock does.
///
/// Name: provisional.
#[derive(Clone, Copy, Debug, Default)]
pub struct SpinOnly;

impl Parking for SpinOnly {
    fn spin_limit(&self) -> u32 {
        u32::MAX
    }
    fn can_park(&self) -> bool {
        false
    }
    fn park(&self) {}
    fn wake(&self, _slot: usize) {}
}

/// The value of a node's `parked` word when no waiter has parked on it. A parked waiter writes
/// `slot + 1`, so every value but this one names a slot: [`parked_word`] and [`parked_slot`].
const NOBODY: usize = 0;

/// The word a waiter in `slot` writes into its predecessor's node to say it parked.
#[inline(always)]
const fn parked_word(slot: usize) -> usize {
    slot + 1
}

/// The slot a node's `parked` word names, or `None` for [`NOBODY`].
#[inline(always)]
const fn parked_slot(word: usize) -> Option<usize> {
    word.checked_sub(1)
}

/// **One place in the line.** A taker sets `locked` and joins with it; its successor waits for
/// `locked` to clear. Each node sits on its own cache line, so a waiter's spin touches only its
/// predecessor's line.
#[cfg_attr(not(loom), repr(align(64)))]
struct Node {
    /// Set by the taker that joins with this node, cleared by its release.
    locked: AtomicBool,
    /// [`NOBODY`], or the [`parked_word`] of the waiter parked on this node. Written by that
    /// waiter, read by this node's releaser, and cleared by the next taker to join with this node
    /// before it joins.
    parked: AtomicUsize,
}

impl Node {
    #[cfg(not(loom))]
    const fn new() -> Self {
        Self {
            locked: AtomicBool::new(false),
            parked: AtomicUsize::new(NOBODY),
        }
    }

    #[cfg(loom)]
    fn new() -> Self {
        Self {
            locked: AtomicBool::new(false),
            parked: AtomicUsize::new(NOBODY),
        }
    }
}

/// **A slot's own word**: the node it joins with next. Only that slot's taker reads or writes it,
/// so Relaxed suffices; it is atomic only so a slot's taker on one processor and the next on
/// another need no `unsafe`. On its own cache line for the same reason as [`Node`].
#[cfg_attr(not(loom), repr(align(64)))]
struct Slot {
    /// The node index, stored exclusive-or the slot's own index, so a zeroed word means the slot's
    /// own node and the `const` constructor needs no per-slot value.
    next_node: AtomicUsize,
}

/// A queue spinlock holding a `T`, for takers in `SLOTS` slots, whose waiters spin and then park
/// through `P`.
///
/// `T` may be unsized, as for `std::sync::Mutex`, and only `new` and `into_inner` need the size.
///
/// # Examples
///
/// ```
/// use queue_lock::{QueueLock, SpinOnly};
///
/// static HITS: QueueLock<u32, SpinOnly, 2> = QueueLock::new(0, SpinOnly);
///
/// // SAFETY: each thread uses its own slot, 0 or 1, and holds one guard at a time.
/// let other = std::thread::spawn(|| *unsafe { HITS.lock(1) } += 1);
/// *unsafe { HITS.lock(0) } += 1;
/// other.join().unwrap();
/// assert_eq!(*unsafe { HITS.lock(0) }, 2);
/// ```
///
/// Name: provisional.
pub struct QueueLock<T: ?Sized, P, const SLOTS: usize> {
    /// The index of the node the last taker joined with.
    tail: AtomicUsize,
    /// Nodes `0..SLOTS`; each slot starts owning the node of its own index.
    nodes: [Node; SLOTS],
    /// Node `SLOTS`, unlocked, the line's tail before any taker joins.
    spare: Node,
    slots: [Slot; SLOTS],
    parking: P,
    data: UnsafeCell<T>,
}

// SAFETY: the line gives one guard at a time the data, so sharing the lock between threads moves
// the `T` between them and never shares it; that needs `T: Send`, as for `std::sync::Mutex`, and
// the parking is called from every taker, so it must be `Sync`. The claim is the loom models'
// (`interleavings` below): no two guards' accesses go unordered.
unsafe impl<T: ?Sized + Send, P: Sync, const SLOTS: usize> Sync for QueueLock<T, P, SLOTS> {}

/// The lock, held. Dropping it releases the holder's node with a Release store and wakes the
/// successor if it parked.
///
/// The `PhantomData` makes the guard `Sync` only when `T` is, and `Send` only when `T` is.
///
/// Name: provisional.
#[must_use = "dropping the guard releases the lock at once"]
pub struct QueueLockGuard<'a, T: ?Sized, P: Parking, const SLOTS: usize> {
    lock: &'a QueueLock<T, P, SLOTS>,
    slot: usize,
    /// The node this guard joined with, which its successor waits on.
    mine: usize,
    /// The node of the taker before, now released; the slot joins with it next time.
    predecessor: usize,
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

/// Which of the two fences of the wake-up handshake a release makes. Every caller outside the
/// falsification model passes [`Handshake::Fenced`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum Handshake {
    Fenced,
    #[cfg(all(test, loom))]
    ReleaseWithoutFence,
}

impl<T, P, const SLOTS: usize> QueueLock<T, P, SLOTS> {
    /// An unlocked lock holding `value`, whose waiters park through `parking`.
    ///
    /// `const` off the loom path so a kernel static can hold one, under Kani too, where a kernel
    /// static is still built by it. Loom's atomics and cells have no const constructor, so loom
    /// takes `built_one_by_one` instead.
    ///
    /// Name: provisional.
    #[cfg(not(loom))]
    pub const fn new(value: T, parking: P) -> Self {
        Self {
            tail: AtomicUsize::new(SLOTS),
            nodes: [const { Node::new() }; SLOTS],
            spare: Node::new(),
            slots: [const {
                Slot {
                    next_node: AtomicUsize::new(0),
                }
            }; SLOTS],
            parking,
            data: UnsafeCell::new(value),
        }
    }

    /// An unlocked lock holding `value`. See the `const` twin above for why there are two.
    ///
    /// Name: provisional.
    #[cfg(loom)]
    pub fn new(value: T, parking: P) -> Self {
        Self::built_one_by_one(value, parking)
    }

    /// The same lock as [`new`](Self::new), each array element built in turn. Loom has no const
    /// constructors, and the crate's Kani harness takes it because Kani 0.68 stops with an
    /// internal error ("Allocation is bigger than largest integer") on the constant arrays the
    /// `const` one builds at run time.
    #[cfg(any(loom, kani))]
    fn built_one_by_one(value: T, parking: P) -> Self {
        Self {
            tail: AtomicUsize::new(SLOTS),
            nodes: core::array::from_fn(|_| Node::new()),
            spare: Node::new(),
            slots: core::array::from_fn(|_| Slot {
                next_node: AtomicUsize::new(0),
            }),
            parking,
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

impl<T: ?Sized, P: Parking, const SLOTS: usize> QueueLock<T, P, SLOTS> {
    /// **Take the lock for `slot`**: join the line, wait for the taker ahead, and return holding
    /// the lock. Takers enter in the order their joins reached the line.
    ///
    /// # Safety
    ///
    /// `slot` is below `SLOTS` (else this panics), and no other taker uses `slot` from the start
    /// of this call until the returned guard is dropped; that drop happens before `slot`'s next
    /// `lock`. Two takers in one slot share a node, and the line it builds can admit both.
    ///
    /// Name: provisional.
    #[inline(always)]
    pub unsafe fn lock(&self, slot: usize) -> QueueLockGuard<'_, T, P, SLOTS> {
        // SAFETY: forwarded unweakened.
        unsafe { self.lock_with(slot, || {}, || {}) }
    }

    /// **Take the lock as [`lock`](Self::lock) does, calling `queued` once this taker holds its
    /// place in line**: after it joins and before it waits. Every taker `queued` sees enter before
    /// this one joined before it.
    ///
    /// For a caller that measures its own wait from the moment it joined, such as a test that
    /// counts how many takers entered ahead of it.
    ///
    /// # Safety
    ///
    /// As for [`lock`](Self::lock).
    ///
    /// Name: provisional, `crates/ticket_lock`'s.
    #[inline(always)]
    pub unsafe fn lock_queued(
        &self,
        slot: usize,
        queued: impl FnOnce(),
    ) -> QueueLockGuard<'_, T, P, SLOTS> {
        // SAFETY: forwarded unweakened.
        unsafe { self.lock_with(slot, queued, || {}) }
    }

    /// **Take the lock as [`lock`](Self::lock) does, calling `waiting` only if the taker ahead
    /// still holds the lock when this one first looks**, before it waits. A caller that times
    /// contended takes starts its clock there.
    ///
    /// # Safety
    ///
    /// As for [`lock`](Self::lock).
    ///
    /// Name: provisional.
    #[inline(always)]
    pub unsafe fn lock_noting_wait(
        &self,
        slot: usize,
        waiting: impl FnOnce(),
    ) -> QueueLockGuard<'_, T, P, SLOTS> {
        // SAFETY: forwarded unweakened.
        unsafe { self.lock_with(slot, || {}, waiting) }
    }

    /// The data, through exclusive access to the lock. Not available under `--cfg loom`, whose
    /// cell's `get_mut` hands out a tracked pointer rather than a reference.
    ///
    /// Name: provisional, in the standard library's spelling and meaning (`Mutex::get_mut`).
    #[cfg(not(loom))]
    pub fn get_mut(&mut self) -> &mut T {
        self.data.get_mut()
    }

    /// Node `index`: one of the slots' nodes, or the spare.
    #[inline(always)]
    fn node(&self, index: usize) -> &Node {
        self.nodes.get(index).unwrap_or(&self.spare)
    }

    /// Join the line, then wait. The three public takes differ only in their two calls.
    ///
    /// # Safety
    ///
    /// As for [`lock`](Self::lock).
    #[inline(always)]
    unsafe fn lock_with(
        &self,
        slot: usize,
        queued: impl FnOnce(),
        waiting: impl FnOnce(),
    ) -> QueueLockGuard<'_, T, P, SLOTS> {
        let (mine, predecessor) = self.join(slot);
        queued();
        if self.node(predecessor).locked.load(Ordering::Acquire) {
            waiting();
            self.wait_for(slot, predecessor);
        }
        QueueLockGuard {
            lock: self,
            slot,
            mine,
            predecessor,
            _data: PhantomData,
        }
    }

    /// **Join the line**: mark this slot's next node locked and swap it in as the tail. Returns
    /// that node and the one it replaced, whose taker is this one's predecessor.
    #[inline(always)]
    fn join(&self, slot: usize) -> (usize, usize) {
        let mine = self.slots[slot].next_node.load(Ordering::Relaxed) ^ slot;
        let node = self.node(mine);
        // Clear the word a waiter on this node's last use left, before any successor can see the
        // node: the swap below publishes both stores.
        node.parked.store(NOBODY, Ordering::Relaxed);
        node.locked.store(true, Ordering::Relaxed);
        // Release publishes the two stores above to the successor that swaps after this one;
        // Acquire pairs with the predecessor's swap, so this taker sees its node marked locked.
        let predecessor = self.tail.swap(mine, Ordering::AcqRel);
        (mine, predecessor)
    }

    /// **Wait for the predecessor's release**: spin [`Parking::spin_limit`] steps, then, where
    /// [`Parking::can_park`] allows, say so in the predecessor's node and park. Cold and out of
    /// line, so an uncontended take carries none of the spin or the park in its instruction stream.
    #[cold]
    #[inline(never)]
    fn wait_for(&self, slot: usize, predecessor: usize) {
        let node = self.node(predecessor);
        let limit = self.parking.spin_limit();
        let mut spins = 0u32;
        // Acquire pairs with the predecessor's Release store in `release`.
        while node.locked.load(Ordering::Acquire) {
            if spins < limit || !self.parking.can_park() {
                spins = spins.saturating_add(1);
                pause();
                continue;
            }
            // The waiter's half of the handshake: write `parked`, fence, read `locked`. With the
            // releaser's half, at least one of the two reads sees the other side's write.
            node.parked.store(parked_word(slot), Ordering::Relaxed);
            // PAIR: `release`'s fence(SeqCst), between its `locked` store and its `parked` load.
            fence(Ordering::SeqCst);
            if !node.locked.load(Ordering::Acquire) {
                break;
            }
            self.parking.park();
        }
    }

    /// **Wake the waiter parked in `slot`**, out of line and cold for the reason
    /// [`wait_for`](Self::wait_for) is: a release that finds nobody parked never reaches it.
    #[cold]
    #[inline(never)]
    fn wake_parked(&self, slot: usize) {
        self.parking.wake(slot);
    }

    /// **Release `mine`, and wake whoever parked on it.** `handshake` is a parameter only so the
    /// falsification model can drop the releaser's fence.
    #[inline(always)]
    fn release(&self, guard_slot: usize, mine: usize, predecessor: usize, handshake: Handshake) {
        let node = self.node(mine);
        // Release: publish everything this holder wrote to the successor's Acquire.
        node.locked.store(false, Ordering::Release);
        // The releaser's half of the handshake: write `locked` (above), fence, read `parked`.
        if handshake == Handshake::Fenced {
            // PAIR: `wait_for`'s fence(SeqCst), between its `parked` store and its `locked` load.
            fence(Ordering::SeqCst);
        }
        if let Some(parked) = parked_slot(node.parked.load(Ordering::Relaxed)) {
            self.wake_parked(parked);
        }
        // The predecessor's node is free: its taker has moved on and nobody else joined with it.
        self.slots[guard_slot]
            .next_node
            .store(predecessor ^ guard_slot, Ordering::Relaxed);
    }
}

impl<T: Default, P: Default, const SLOTS: usize> Default for QueueLock<T, P, SLOTS> {
    fn default() -> Self {
        Self::new(T::default(), P::default())
    }
}

/// Prints no data: reading it means taking the lock, and that needs a slot.
impl<T: ?Sized, P, const SLOTS: usize> core::fmt::Debug for QueueLock<T, P, SLOTS> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("QueueLock").finish_non_exhaustive()
    }
}

impl<T: ?Sized + core::fmt::Debug, P: Parking, const SLOTS: usize> core::fmt::Debug
    for QueueLockGuard<'_, T, P, SLOTS>
{
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Debug::fmt(&**self, f)
    }
}

impl<T: ?Sized + core::fmt::Display, P: Parking, const SLOTS: usize> core::fmt::Display
    for QueueLockGuard<'_, T, P, SLOTS>
{
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Display::fmt(&**self, f)
    }
}

impl<T: ?Sized, P: Parking, const SLOTS: usize> Drop for QueueLockGuard<'_, T, P, SLOTS> {
    #[inline(always)]
    fn drop(&mut self) {
        self.lock
            .release(self.slot, self.mine, self.predecessor, Handshake::Fenced);
    }
}

impl<T: ?Sized, P: Parking, const SLOTS: usize> Deref for QueueLockGuard<'_, T, P, SLOTS> {
    type Target = T;
    #[inline(always)]
    fn deref(&self) -> &T {
        // SAFETY: this guard exists only after its taker saw its predecessor's node unlocked, and
        // its own node stays locked until this guard's drop, so the successor cannot enter before
        // the Release store there; `&self` ties the borrow to the guard. Checked by the loom models
        // (`interleavings` below), not assumed.
        unsafe { &*read(&self.lock.data) }
    }
}

impl<T: ?Sized, P: Parking, const SLOTS: usize> DerefMut for QueueLockGuard<'_, T, P, SLOTS> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: as for `deref` directly above, and `&mut self` makes this borrow the guard's only
        // one.
        unsafe { &mut *write(&self.lock.data) }
    }
}

// --- The ordinary host tests -----------------------------------------------------------------
//
// What each call means, and runs of real threads that park. The interleavings are the loom module
// below.
#[cfg(test)]
#[cfg(not(loom))]
mod tests {
    use std::sync::atomic::AtomicU32;
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, Thread};
    use std::time::Duration;

    use super::*;

    /// Every body runs on a worker with a deadline: `lock` waits until it is released, so a mutant
    /// that breaks the release or loses a wake-up would hang the suite rather than fail it. Three
    /// seconds is over ten times the slowest of these bodies, and short enough that the suite's hangs
    /// together fail inside the mutation gate's 20-second test timeout.
    fn bounded(what: &str, body: impl FnOnce() + Send + 'static) {
        bounded_for(what, Duration::from_secs(3), body);
    }

    /// [`bounded`] with its own deadline, for the one body that takes seconds.
    fn bounded_for(what: &str, deadline: Duration, body: impl FnOnce() + Send + 'static) {
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            body();
            let _ = sender.send(());
        });
        match receiver.recv_timeout(deadline) {
            Ok(()) => {}
            Err(RecvTimeoutError::Disconnected) => {
                panic!("{what}: the body panicked; its own message is above")
            }
            Err(RecvTimeoutError::Timeout) => {
                panic!("{what}: a taker never entered (no release, or a lost wake-up)")
            }
        }
    }

    /// Parks with `std::thread::park`, whose token makes a wake that came first return at once, as
    /// a pending interrupt does at a wait-for-interrupt instruction. Counts parks and wakes.
    struct ThreadParking {
        threads: Mutex<Vec<Option<Thread>>>,
        spin_limit: u32,
        parks: AtomicU32,
        wakes: AtomicU32,
    }

    impl ThreadParking {
        fn new(slots: usize, spin_limit: u32) -> Self {
            Self {
                threads: Mutex::new(vec![None; slots]),
                spin_limit,
                parks: AtomicU32::new(0),
                wakes: AtomicU32::new(0),
            }
        }
        fn register(&self, slot: usize) {
            self.threads.lock().unwrap()[slot] = Some(thread::current());
        }
    }

    impl Parking for ThreadParking {
        fn spin_limit(&self) -> u32 {
            self.spin_limit
        }
        fn can_park(&self) -> bool {
            true
        }
        fn park(&self) {
            self.parks.fetch_add(1, Ordering::Relaxed);
            thread::park();
        }
        fn wake(&self, slot: usize) {
            self.wakes.fetch_add(1, Ordering::Relaxed);
            if let Some(t) = &self.threads.lock().unwrap()[slot] {
                t.unpark();
            }
        }
    }

    /// The parking that hands out no data: `Arc` so each test thread can register itself.
    type Parked<T, const SLOTS: usize> = QueueLock<T, Arc<ThreadParking>, SLOTS>;

    impl Parking for Arc<ThreadParking> {
        fn spin_limit(&self) -> u32 {
            (**self).spin_limit()
        }
        fn can_park(&self) -> bool {
            (**self).can_park()
        }
        fn park(&self) {
            (**self).park();
        }
        fn wake(&self, slot: usize) {
            (**self).wake(slot);
        }
    }

    #[test]
    fn the_parked_word_names_every_slot_and_nobody_is_none() {
        assert_eq!(parked_slot(NOBODY), None);
        for slot in [0, 1, 7, usize::MAX - 1] {
            assert_eq!(parked_slot(parked_word(slot)), Some(slot));
        }
    }

    #[test]
    fn the_standard_methods_read_and_move_the_data() {
        bounded("the standard methods", || {
            let mut lock = QueueLock::<u32, SpinOnly, 1>::new(3, SpinOnly);
            *lock.get_mut() += 1;
            // SAFETY: one thread, slot 0, one guard at a time.
            assert_eq!(*unsafe { lock.lock(0) }, 4);
            assert_eq!(lock.into_inner(), 4);
            let fresh = QueueLock::<u32, SpinOnly, 1>::default();
            // SAFETY: as above.
            let guard = unsafe { fresh.lock(0) };
            assert_eq!(*guard, 0);
            assert_eq!(format!("{guard} {guard:?}"), "0 0");
            assert_eq!(format!("{fresh:?}"), "QueueLock { .. }");
        });
    }

    #[test]
    fn a_lock_around_a_slice_hands_out_the_slice() {
        bounded("a lock around a slice", || {
            let lock: &QueueLock<[u32], SpinOnly, 1> = &QueueLock::new([1, 2, 3], SpinOnly);
            // SAFETY: one thread, slot 0, one guard at a time.
            (unsafe { lock.lock(0) })[1] = 5;
            // SAFETY: as above.
            let guard = unsafe { lock.lock(0) };
            assert_eq!(&*guard, &[1, 5, 3]);
            assert_eq!(format!("{guard:?}"), "[1, 5, 3]");
        });
    }

    /// **`SpinOnly` spins and never parks**: the bound is never reached, and parking is refused if
    /// it were.
    #[test]
    fn spin_only_never_reaches_its_bound_and_refuses_to_park() {
        assert_eq!(SpinOnly.spin_limit(), u32::MAX);
        assert!(!SpinOnly.can_park());
    }

    /// Counts parks and says when a waiter has entered the wait. Its park yields, so a waiter that
    /// parks here keeps rechecking the lock and never needs a wake.
    struct CountingParking {
        spin_limit: u32,
        can_park: bool,
        waiting: std::sync::atomic::AtomicBool,
        parks: AtomicU32,
    }

    impl Parking for CountingParking {
        fn spin_limit(&self) -> u32 {
            // `wait_for` reads the bound first, so this marks a waiter that has entered the wait.
            self.waiting.store(true, Ordering::Release);
            self.spin_limit
        }
        fn can_park(&self) -> bool {
            self.can_park
        }
        fn park(&self) {
            self.parks.fetch_add(1, Ordering::Relaxed);
            thread::yield_now();
        }
        fn wake(&self, _slot: usize) {}
    }

    /// One waiter behind a holder that releases only once the waiter is in the wait. Returns how
    /// many times the waiter parked.
    fn parks_behind_a_holder(spin_limit: u32, can_park: bool) -> u32 {
        let lock: &'static QueueLock<u32, CountingParking, 2> =
            Box::leak(Box::new(QueueLock::new(
                0,
                CountingParking {
                    spin_limit,
                    can_park,
                    waiting: std::sync::atomic::AtomicBool::new(false),
                    parks: AtomicU32::new(0),
                },
            )));
        // SAFETY: this thread uses slot 0 and the waiter slot 1, each one guard at a time.
        let held = unsafe { lock.lock(0) };
        // SAFETY: as above.
        let waiter = thread::spawn(move || *unsafe { lock.lock(1) } += 1);
        while !lock.parking.waiting.load(Ordering::Acquire) {
            thread::yield_now();
        }
        drop(held);
        waiter.join().unwrap();
        lock.parking.parks.load(Ordering::Relaxed)
    }

    /// **A waiter spins before it parks, and parks only where it may**: with the bound out of
    /// reach it never parks, and with parking refused it never parks even past a bound of 0.
    #[test]
    fn a_waiter_parks_only_past_the_bound_and_only_where_parking_is_allowed() {
        bounded("parks only past the bound", || {
            assert_eq!(
                parks_behind_a_holder(u32::MAX, true),
                0,
                "parked inside the bound"
            );
            assert_eq!(
                parks_behind_a_holder(0, false),
                0,
                "parked where parking is refused"
            );
        });
    }

    /// **One slot retaking the lock walks the nodes**: each release hands the slot the node it
    /// waited on, and the line still admits it every time, with every write kept.
    #[test]
    fn one_slot_retaking_the_lock_moves_through_the_nodes() {
        bounded("one slot retakes", || {
            let lock = QueueLock::<u32, SpinOnly, 2>::new(0, SpinOnly);
            let mut joined_with = Vec::new();
            for _ in 0..4 {
                // SAFETY: one thread, slot 1, one guard at a time.
                let mut guard = unsafe { lock.lock(1) };
                joined_with.push(guard.mine);
                *guard += 1;
            }
            // Slot 1 starts with node 1 and the spare (2) is the tail; after each release it owns
            // the node it waited on.
            assert_eq!(joined_with, [1, 2, 1, 2]);
            // SAFETY: as above, slot 0 now.
            assert_eq!(*unsafe { lock.lock(0) }, 4);
        });
    }

    /// **Two slots alternating trade nodes and never lose one**: after any run, the slots' next
    /// nodes and the tail are three different nodes.
    #[test]
    fn alternating_slots_keep_every_node_owned_once() {
        bounded("alternating slots", || {
            let lock = QueueLock::<u32, SpinOnly, 2>::new(0, SpinOnly);
            for slot in [0, 1, 1, 0, 1, 0, 0, 1] {
                // SAFETY: one thread, one guard at a time.
                drop(unsafe { lock.lock(slot) });
                let mut owned = [
                    lock.slots[0].next_node.load(Ordering::Relaxed),
                    lock.slots[1].next_node.load(Ordering::Relaxed) ^ 1,
                    lock.tail.load(Ordering::Relaxed),
                ];
                owned.sort_unstable();
                assert_eq!(owned, [0, 1, 2], "a node was lost or owned twice");
            }
        });
    }

    #[test]
    fn lock_noting_wait_calls_waiting_only_when_the_lock_is_held() {
        bounded("waiting only when held", || {
            let lock = Arc::new(QueueLock::<u32, SpinOnly, 2>::new(0, SpinOnly));
            let mut calls = 0;
            // SAFETY: slot 0 on this thread, one guard at a time.
            drop(unsafe { lock.lock_noting_wait(0, || calls += 1) });
            assert_eq!(calls, 0, "an uncontended take reported a wait");

            // SAFETY: as above.
            let held = unsafe { lock.lock(0) };
            let (sender, receiver) = mpsc::channel();
            let mine = Arc::clone(&lock);
            let waiter = thread::spawn(move || {
                // SAFETY: slot 1 on this thread alone.
                let mut guard = unsafe { mine.lock_noting_wait(1, || sender.send(()).unwrap()) };
                *guard += 1;
            });
            receiver.recv().unwrap();
            drop(held);
            waiter.join().unwrap();
            // SAFETY: as above.
            assert_eq!(*unsafe { lock.lock(0) }, 1);
        });
    }

    #[test]
    fn lock_queued_calls_queued_once_after_the_join_and_before_the_wait() {
        bounded("lock_queued calls queued in line", || {
            let lock = Arc::new(QueueLock::<u32, SpinOnly, 2>::new(0, SpinOnly));
            // SAFETY: slot 0 on this thread, one guard at a time.
            let held = unsafe { lock.lock(0) };
            let (sender, receiver) = mpsc::channel();
            let mine = Arc::clone(&lock);
            let waiter = thread::spawn(move || {
                let mut calls = 0;
                // SAFETY: slot 1 on this thread alone.
                let mut guard = unsafe {
                    mine.lock_queued(1, || {
                        calls += 1;
                        // Joined: the tail is slot 1's node. Not yet entered: slot 0 still holds.
                        sender.send(mine.tail.load(Ordering::Relaxed)).unwrap();
                    })
                };
                *guard += 1;
                calls
            });
            assert_eq!(
                receiver.recv().unwrap(),
                1,
                "queued ran before the join, or after the wait"
            );
            assert_eq!(*held, 0, "the waiter entered while the lock was held");
            drop(held);
            assert_eq!(waiter.join().unwrap(), 1, "queued ran other than once");
            // SAFETY: as above.
            assert_eq!(*unsafe { lock.lock(0) }, 1);
        });
    }

    /// **Real threads enter in the order they joined, and park while they wait.** The main thread
    /// holds the lock while three threads join one after another and park (a spin limit of zero),
    /// then releases; each records its slot inside, and the record must come out in join order.
    #[test]
    fn parked_waiters_enter_in_the_order_they_joined() {
        bounded("parked waiters enter in order", || {
            let parking = Arc::new(ThreadParking::new(4, 0));
            let lock: Arc<Parked<Vec<usize>, 4>> =
                Arc::new(QueueLock::new(Vec::new(), Arc::clone(&parking)));
            // SAFETY: slot 0 on this thread alone, one guard at a time.
            let held = unsafe { lock.lock(0) };
            let waiters: Vec<_> = (1..=3usize)
                .map(|slot| {
                    let mine = Arc::clone(&lock);
                    let parking = Arc::clone(&parking);
                    let handle = thread::spawn(move || {
                        parking.register(slot);
                        // SAFETY: slot `slot` on this thread alone.
                        unsafe { mine.lock(slot) }.push(slot);
                    });
                    // The next waiter starts only once this one has joined.
                    while lock.tail.load(Ordering::Relaxed) != slot {
                        thread::yield_now();
                    }
                    handle
                })
                .collect();
            // Every waiter parks before the release, or the test does not show parking.
            while parking.parks.load(Ordering::Relaxed) < 3 {
                thread::yield_now();
            }
            drop(held);
            for w in waiters {
                w.join().unwrap();
            }
            // SAFETY: as above.
            assert_eq!(*unsafe { lock.lock(0) }, [1, 2, 3]);
            assert!(
                parking.wakes.load(Ordering::Relaxed) >= 3,
                "a parked waiter entered without a wake"
            );
        });
    }

    /// **Many threads hammering the lock lose no update and no wake-up**, parking after a few
    /// spins. Four slots, 20,000 takes each.
    #[test]
    fn contending_threads_that_park_lose_no_update() {
        // About 3 s unoptimized on its own; four times that before it counts as a hang.
        bounded_for("contention with parking", Duration::from_secs(12), || {
            const SLOTS: usize = 4;
            const TAKES: u64 = 20_000;
            let parking = Arc::new(ThreadParking::new(SLOTS, 64));
            let lock: Arc<Parked<u64, SLOTS>> = Arc::new(QueueLock::new(0, Arc::clone(&parking)));
            let takers: Vec<_> = (0..SLOTS)
                .map(|slot| {
                    let lock = Arc::clone(&lock);
                    let parking = Arc::clone(&parking);
                    thread::spawn(move || {
                        parking.register(slot);
                        for _ in 0..TAKES {
                            // SAFETY: slot `slot` on this thread alone, one guard at a time.
                            *unsafe { lock.lock(slot) } += 1;
                        }
                    })
                })
                .collect();
            for t in takers {
                t.join().unwrap();
            }
            // SAFETY: every taker has joined, so slot 0 is free.
            assert_eq!(*unsafe { lock.lock(0) }, SLOTS as u64 * TAKES);
        });
    }
}

// --- The loom models -------------------------------------------------------------------------
#[cfg(test)]
#[cfg(loom)]
mod interleavings {
    //! Every interleaving of two and three takers, and every reordering C11 permits within them.
    //! Run with `script/interleaving-check`.
    //!
    //! The data inside the lock is a loom cell read and written only through the guard, so an
    //! execution in which two guards' accesses go unordered fails the run: that is exclusion and
    //! the happens-before edge in one property. Each taker also appends its slot and the node it
    //! joined after, and the list must come out in join order. Parking is loom's own thread
    //! park: a waiter that parks after the release that should have woken it stays parked, and loom
    //! reports the deadlock, so a lost wake-up fails the run.
    //!
    //! Every taker is a spawned thread, and the model's main thread only spawns and joins. Loom's
    //! `unpark` makes runnable a thread blocked on anything, a join or a loom mutex included, and
    //! the lock's stale wakes (harmless to a processor, which rechecks and halts again) would then
    //! break loom's own bookkeeping. A taker blocks on nothing but its park, and the register of
    //! takers is a standard mutex, which never blocks under loom's one-thread-at-a-time schedule.

    // The standard library's `Arc`, not loom's: the falsification ends in loom's deadlock panic,
    // and a loom `Arc` dropped while that panic unwinds panics again and aborts the test binary.
    // The standard library's `Mutex` for the register of takers: see the module comment.
    use std::sync::{Arc, Mutex};

    use loom::cell::UnsafeCell;
    use loom::thread::{self, Thread};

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

    /// Parks every waiter at once (a spin limit of zero), so loom explores the handshake rather
    /// than the spin. `PARKED` marks that some execution parked, `WOKEN` that a release woke one.
    struct LoomParking {
        threads: Mutex<Vec<Option<Thread>>>,
        parked: &'static Reached,
        woken: &'static Reached,
    }

    impl Parking for Arc<LoomParking> {
        fn spin_limit(&self) -> u32 {
            0
        }
        fn can_park(&self) -> bool {
            true
        }
        fn park(&self) {
            self.parked.mark();
            thread::park();
        }
        fn wake(&self, slot: usize) {
            self.woken.mark();
            // A wake to a thread not yet registered finds nobody; that thread has not joined yet,
            // so it is not parked on this node.
            let thread = self.threads.lock().unwrap()[slot].clone();
            if let Some(t) = thread {
                t.unpark();
            }
        }
    }

    impl LoomParking {
        /// Records the calling thread as the one in `slot`, for `wake` to find.
        fn register(&self, slot: usize) {
            self.threads.lock().unwrap()[slot] = Some(thread::current());
        }
    }

    type Lock<T> = QueueLock<T, Arc<LoomParking>, 3>;

    fn parking(parked: &'static Reached, woken: &'static Reached) -> Arc<LoomParking> {
        Arc::new(LoomParking {
            threads: Mutex::new(vec![None; 3]),
            parked,
            woken,
        })
    }

    /// The body of a contention model: `takers` threads, in slots `0..takers`, each join the line,
    /// wait, and append `(slot, predecessor)` inside the lock. The list must then be one chain:
    /// each entry's predecessor is the node of the entry before it, starting from the spare. That
    /// is join order, since the swap that returned each predecessor is the join. `seen[i]` marks
    /// that some taker found `i` entries already there.
    fn contend(
        takers: usize,
        seen: &'static [Reached],
        parked: &'static Reached,
        woken: &'static Reached,
    ) -> impl Fn() + Sync + Send + 'static {
        fn take(lock: &Lock<Vec<(usize, usize, usize)>>, slot: usize) -> usize {
            lock.parking.register(slot);
            // SAFETY: each thread of the model uses its own slot, once.
            let mut guard = unsafe { lock.lock(slot) };
            let found = guard.len();
            let entry = (slot, guard.mine, guard.predecessor);
            guard.push(entry);
            found
        }

        move || {
            let lock = Arc::new(Lock::new(Vec::new(), parking(parked, woken)));
            let handles: Vec<_> = (0..takers)
                .map(|slot| {
                    let lock = Arc::clone(&lock);
                    thread::spawn(move || take(&lock, slot))
                })
                .collect();
            for h in handles {
                seen[h.join().unwrap()].mark();
            }
            // SAFETY: every taker has joined, so slot 0 is free.
            let entered = unsafe { lock.lock(0) }.clone();
            assert_eq!(entered.len(), takers, "an update was lost");
            let mut expected_predecessor = 3; // the spare, node `SLOTS`
            for (slot, mine, predecessor) in entered {
                assert_eq!(
                    predecessor, expected_predecessor,
                    "slot {slot} entered out of the order the takers joined"
                );
                expected_predecessor = mine;
            }
        }
    }

    /// **Two takers never hold the lock at once**, the second sees the first's write, they enter
    /// in the order they joined, and a waiter that parks is always woken.
    #[test]
    fn two_takers_are_exclusive_ordered_and_never_lose_a_wake_up() {
        static SEEN: [Reached; 2] = [Reached::new(), Reached::new()];
        static PARKED: Reached = Reached::new();
        static WOKEN: Reached = Reached::new();
        loom::model(contend(2, &SEEN, &PARKED, &WOKEN));
        SEEN[0].assert("a taker that went first");
        SEEN[1].assert("a taker that went second, after the first's release");
        PARKED.assert("a waiter that parked");
        WOKEN.assert("a release that woke a parked waiter");
    }

    /// **The three-taker model's preemption bound**, as `crates/ticket_lock`'s: at two, loom stops
    /// at its branch limit on spin-wait loops rather than on a fault in the lock.
    const PREEMPTIONS: usize = 1;

    /// **Three takers never hold the lock at once**, each sees every earlier holder's write, they
    /// enter in the order they joined, and no parked waiter is left parked.
    #[test]
    fn three_takers_are_exclusive_ordered_and_never_lose_a_wake_up() {
        static SEEN: [Reached; 3] = [Reached::new(), Reached::new(), Reached::new()];
        static PARKED: Reached = Reached::new();
        static WOKEN: Reached = Reached::new();
        let mut model = loom::model::Builder::new();
        model.preemption_bound = Some(PREEMPTIONS);
        model.check(contend(3, &SEEN, &PARKED, &WOKEN));
        SEEN[0].assert("a taker that went first");
        SEEN[1].assert("a taker that went second");
        SEEN[2].assert("a taker that went third, after two releases");
        PARKED.assert("a waiter that parked");
        WOKEN.assert("a release that woke a parked waiter");
    }

    /// **One slot that retakes the lock reuses a node a waiter parked on**: slot 0 takes twice, so
    /// its second take joins with the node slot 1 waited on, and the release of the first take may
    /// read that node's `parked` word late. Nobody is left parked and nobody enters twice.
    #[test]
    fn a_reused_node_wakes_nobody_wrongly_and_loses_no_wake_up() {
        static PARKED: Reached = Reached::new();
        static WOKEN: Reached = Reached::new();
        loom::model(|| {
            let lock = Arc::new(Lock::new(0u32, parking(&PARKED, &WOKEN)));
            let other = {
                let lock = Arc::clone(&lock);
                thread::spawn(move || {
                    lock.parking.register(1);
                    // SAFETY: slot 1 on this thread alone, one guard at a time.
                    *unsafe { lock.lock(1) } += 1;
                })
            };
            let twice = {
                let lock = Arc::clone(&lock);
                thread::spawn(move || {
                    lock.parking.register(0);
                    for _ in 0..2 {
                        // SAFETY: slot 0 on this thread alone, one guard at a time.
                        *unsafe { lock.lock(0) } += 1;
                    }
                })
            };
            other.join().unwrap();
            twice.join().unwrap();
            // SAFETY: as above.
            assert_eq!(*unsafe { lock.lock(0) }, 3);
        });
        PARKED.assert("a waiter that parked");
        WOKEN.assert("a release that woke a parked waiter");
    }

    /// A write outside the lock, made before the release, and read by the next holder only when
    /// the lock's data says it was made.
    #[test]
    fn a_release_publishes_what_the_holder_wrote_before_it() {
        static PARKED: Reached = Reached::new();
        static WOKEN: Reached = Reached::new();
        loom::model(|| {
            let shared = Arc::new((
                Lock::new(false, parking(&PARKED, &WOKEN)),
                UnsafeCell::new(0u32),
            ));
            let writer = {
                let shared = Arc::clone(&shared);
                thread::spawn(move || {
                    let (lock, payload) = &*shared;
                    lock.parking.register(1);
                    // SAFETY: the reader touches the payload only after seeing `true` under the
                    // lock, which this thread stores after this write; the lock's edge orders the
                    // two.
                    payload.with_mut(|p| unsafe { *p = 7 });
                    // SAFETY: slot 1 on this thread alone.
                    *unsafe { lock.lock(1) } = true;
                })
            };
            let reader = {
                let shared = Arc::clone(&shared);
                thread::spawn(move || {
                    let (lock, payload) = &*shared;
                    lock.parking.register(0);
                    // SAFETY: slot 0 on this thread alone.
                    if *unsafe { lock.lock(0) } {
                        // SAFETY: see the write above.
                        payload.with(|p| assert_eq!(unsafe { *p }, 7));
                    }
                })
            };
            writer.join().unwrap();
            reader.join().unwrap();
        });
    }

    /// The two-taker model with the releaser's fence removed: slot 1 holds, slot 0 waits and
    /// parks, and slot 1's release drops the fence between its `locked` store and its `parked`
    /// load.
    fn release_without_the_fence() {
        static PARKED: Reached = Reached::new();
        static WOKEN: Reached = Reached::new();
        let lock = Arc::new(Lock::new(0u32, parking(&PARKED, &WOKEN)));
        let holder = {
            let lock = Arc::clone(&lock);
            thread::spawn(move || {
                lock.parking.register(1);
                // SAFETY: slot 1 on this thread alone.
                let mut guard = unsafe { lock.lock(1) };
                *guard += 1;
                let (slot, mine, predecessor) = (guard.slot, guard.mine, guard.predecessor);
                core::mem::forget(guard);
                lock.release(slot, mine, predecessor, Handshake::ReleaseWithoutFence);
            })
        };
        let waiter = {
            let lock = Arc::clone(&lock);
            thread::spawn(move || {
                lock.parking.register(0);
                // SAFETY: slot 0 on this thread alone.
                *unsafe { lock.lock(0) } += 1;
            })
        };
        holder.join().unwrap();
        waiter.join().unwrap();
    }

    /// **The falsification.** Without the releaser's fence, C11 lets the release read `parked`
    /// before the waiter's write reaches it while the waiter reads `locked` before the release's
    /// write reaches it, so the waiter parks and nobody wakes it. Loom must find that execution and
    /// report the deadlock.
    ///
    /// If this test ever stops panicking, either loom has stopped modeling store buffering across
    /// fences or the handshake no longer depends on the fence.
    #[test]
    #[should_panic(expected = "deadlock")]
    fn a_release_without_its_fence_loses_a_wake_up() {
        loom::model(release_without_the_fence);
    }
}

// --- The Kani proofs -------------------------------------------------------------------------
#[cfg(kani)]
mod verification {
    //! **The handoff, step by step.** Up to three slots each move through idle, joined (the swap
    //! made), and holding (the predecessor's node seen released), in any order Kani chooses, on
    //! the crate's own `join` and `release`. Sequential: the interleavings and the memory model
    //! are loom's; this is the node bookkeeping, which loom checks only for the runs it plays.
    //!
    //! After every step: at most one slot holds; the holder is the earliest joiner still in line;
    //! and every node is accounted for exactly once, as a slot's next node, a joined slot's own
    //! node, or the tail's predecessor chain.

    use super::*;

    const SLOTS: usize = 3;
    const STEPS: usize = 9;

    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Idle,
        Joined {
            mine: usize,
            predecessor: usize,
            ticket: u32,
        },
        Holding {
            mine: usize,
            predecessor: usize,
            ticket: u32,
        },
    }

    /// **The line admits one holder, the earliest to join, and every node has one owner**, after
    /// any sequence of joins and releases by three slots (the module comment says how).
    ///
    /// Falsification: replayable `crates/queue_lock/falsifications/verification.the_line_admits_one_holder_in_join_order_and_loses_no_node.patch`
    #[kani::proof]
    #[kani::unwind(10)]
    fn the_line_admits_one_holder_in_join_order_and_loses_no_node() {
        let lock = QueueLock::<(), SpinOnly, SLOTS>::built_one_by_one((), SpinOnly);
        let mut state = [State::Idle; SLOTS];
        let mut next_ticket = 0u32;
        for _ in 0..STEPS {
            let slot: usize = kani::any();
            kani::assume(slot < SLOTS);
            state[slot] = match state[slot] {
                State::Idle => {
                    let (mine, predecessor) = lock.join(slot);
                    next_ticket += 1;
                    State::Joined {
                        mine,
                        predecessor,
                        ticket: next_ticket,
                    }
                }
                State::Joined {
                    mine,
                    predecessor,
                    ticket,
                } => {
                    if lock.node(predecessor).locked.load(Ordering::Acquire) {
                        state[slot]
                    } else {
                        State::Holding {
                            mine,
                            predecessor,
                            ticket,
                        }
                    }
                }
                State::Holding {
                    mine, predecessor, ..
                } => {
                    lock.release(slot, mine, predecessor, Handshake::Fenced);
                    State::Idle
                }
            };

            // One holder, and it holds the earliest ticket in line.
            let mut holders = 0;
            let mut earliest = u32::MAX;
            let mut holder_ticket = 0;
            for s in state {
                match s {
                    State::Holding { ticket, .. } => {
                        holders += 1;
                        holder_ticket = ticket;
                        earliest = earliest.min(ticket);
                    }
                    State::Joined { ticket, .. } => earliest = earliest.min(ticket),
                    State::Idle => {}
                }
            }
            assert!(holders <= 1, "two slots hold the lock");
            if holders == 1 {
                assert_eq!(holder_ticket, earliest, "a later joiner holds the lock");
            }

            // Every node is either some idle slot's next node or some joined or holding slot's own
            // node, or the oldest in-line slot's predecessor; never two of these.
            let mut uses = [0u8; SLOTS + 1];
            let mut oldest: Option<(u32, usize)> = None;
            for (s, slot_state) in state.iter().enumerate() {
                match *slot_state {
                    State::Idle => {
                        uses[lock.slots[s].next_node.load(Ordering::Relaxed) ^ s] += 1;
                    }
                    State::Joined {
                        mine,
                        predecessor,
                        ticket,
                    }
                    | State::Holding {
                        mine,
                        predecessor,
                        ticket,
                    } => {
                        uses[mine] += 1;
                        if oldest.is_none_or(|(t, _)| ticket < t) {
                            oldest = Some((ticket, predecessor));
                        }
                    }
                }
            }
            match oldest {
                Some((_, predecessor)) => uses[predecessor] += 1,
                // Nobody in line: the tail is the free node.
                None => uses[lock.tail.load(Ordering::Relaxed)] += 1,
            }
            for count in uses {
                assert_eq!(count, 1, "a node was lost or used twice");
            }
        }
    }

    /// **The parked word names exactly the slot that wrote it**, and never collides with
    /// `NOBODY`, for every slot a lock can have.
    ///
    /// Falsification: replayable `crates/queue_lock/falsifications/verification.the_parked_word_round_trips_every_slot.patch`
    #[kani::proof]
    fn the_parked_word_round_trips_every_slot() {
        let slot: usize = kani::any();
        kani::assume(slot < usize::MAX);
        assert_ne!(parked_word(slot), NOBODY);
        assert_eq!(parked_slot(parked_word(slot)), Some(slot));
        assert_eq!(parked_slot(NOBODY), None);
    }
}
