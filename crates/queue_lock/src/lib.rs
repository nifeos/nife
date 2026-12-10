//! **A queue spinlock whose waiters park**: a taker that finds the lock free and nobody in line takes
//! it with one compare-and-swap; any other taker joins a line, waits its turn, first spinning for a
//! bounded number of steps and then parking until the taker ahead wakes it, and enters in the order
//! it joined. The kernel's `InterruptSafeQueueLock` (`kernel/src/sync.rs`) wraps it for
//! `IPC_TABLES` and supplies the park and the wake; this crate is the exclusion, the order, the
//! happens-before edge and the wake-up handshakes, written so loom can check all four (the
//! `interleavings` module; the README says what loom does not check).
//!
//! # The lock word and the line
//!
//! It is the MCS (Mellor-Crummey and Scott, 1991) lock with the lock word Linux's queued spinlock
//! uses (`kernel/locking/qspinlock.c`): one word holds a held bit and the slot of the last taker in
//! line (the tail), so a lock with nobody in line and nobody holding it is the word zero.
//!
//! - **The fast path.** A taker compare-and-swaps the word from zero to held. That succeeds only
//!   when nobody holds the lock and nobody is in line, so a taker that skips the line never passes
//!   anyone waiting in it. An uncontended release compare-and-swaps held back to zero. Neither
//!   touches a node, and the slot is not read.
//! - **The line.** Any other taker writes its slot into the tail and links its node behind the
//!   previous tail's. The taker at the front of the line (the head) waits for the held bit to
//!   clear, sets it, and hands the front of the line to the taker linked behind it; every other
//!   taker waits on its own node for that hand-over. So the head spins on the lock word and every
//!   taker behind it on its own cache line.
//!
//! Linux's word also has a pending bit, which lets one taker wait on the word without a node and
//! enter ahead of the line. This lock has none: a taker that finds anyone in line joins behind
//! them, which is what bounds a waiter's wait by the takers that joined before it.
//!
//! # Parking
//!
//! A waiter that has spun [`Parking::spin_limit`] steps asks [`Parking::can_park`], and if allowed
//! says where it waits and calls [`Parking::park`], which returns when woken or spuriously. A taker
//! behind the head writes its node's `parked` flag, and the hand-over that finds it set wakes it. The
//! head writes its slot into the lock's `head_parked` word, and a release that finds the line
//! non-empty reads that word and wakes the slot it names. Each side does a store, a sequentially
//! consistent fence and a load (Dekker's handshake): the waiter writes where it parks and reads what
//! it waits for, the waker writes what the waiter waits for and reads where it parks, and the fences
//! forbid both reads missing both writes, so no waiter parks after the store that should wake it has
//! been read past (checked in `interleavings`, with a falsification).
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
//! Name: provisional. `queue_lock`: the literature's name for the family MCS belongs to, where
//! `mcs_lock` would be initials; no crate on crates.io has it. Considered `parking_queue_lock`,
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
    /// waiter that is not parked, or that has already entered, must be harmless: a waker can read
    /// where a waiter parked late, after that waiter has moved on.
    ///
    /// Name: provisional.
    fn wake(&self, slot: usize);
}

/// **Never park**: spin until the taker ahead hands over, as a plain MCS lock does.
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

/// The lock word's held bit: set while a taker holds the lock.
const HELD: usize = 1;

/// The value of a slot word (a node's `next`, the lock's `head_parked`) that names no slot. A slot
/// word holds `slot + 1`, so every value but this one names a slot: [`slot_word`] and
/// [`word_slot`].
const NOBODY: usize = 0;

/// The word that names `slot`.
#[inline(always)]
const fn slot_word(slot: usize) -> usize {
    slot + 1
}

/// The slot a word names, or `None` for [`NOBODY`].
#[inline(always)]
const fn word_slot(word: usize) -> Option<usize> {
    word.checked_sub(1)
}

/// The lock word's tail with `slot` last in line: the slot word above the held bit. A slot is an
/// index into an array of nodes of 64 bytes each, so it is below `usize::MAX / 64` and the shift
/// cannot overflow.
#[inline(always)]
const fn tail_word(slot: usize) -> usize {
    slot_word(slot) << 1
}

/// The slot last in line in a lock word, or `None` when nobody is in line.
#[inline(always)]
const fn tail_slot(word: usize) -> Option<usize> {
    word_slot(word >> 1)
}

/// **A slot's place in the line.** Each node sits on its own cache line, so a waiter's spin touches
/// only its own line.
#[cfg_attr(not(loom), repr(align(64)))]
struct Node {
    /// [`NOBODY`], or the [`slot_word`] of the taker that joined behind this one. Written by that
    /// taker once it has joined, read by this one when it hands over the front of the line.
    next: AtomicUsize,
    /// Set by the taker ahead when it hands this one the front of the line.
    head: AtomicBool,
    /// Set by this slot's taker when it parks waiting for `head`; read by the taker ahead after
    /// it sets `head`.
    parked: AtomicBool,
}

impl Node {
    #[cfg(not(loom))]
    const fn new() -> Self {
        Self {
            next: AtomicUsize::new(NOBODY),
            head: AtomicBool::new(false),
            parked: AtomicBool::new(false),
        }
    }

    #[cfg(loom)]
    fn new() -> Self {
        Self {
            next: AtomicUsize::new(NOBODY),
            head: AtomicBool::new(false),
            parked: AtomicBool::new(false),
        }
    }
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
    /// [`HELD`] while a taker holds the lock, or-ed with the [`tail_word`] of the last taker in
    /// line. Zero when the lock is free and nobody is in line.
    word: AtomicUsize,
    /// [`NOBODY`], or the [`slot_word`] of the head of the line, parked waiting for the held bit to
    /// clear. Written by that head, read by a release that finds the line non-empty.
    head_parked: AtomicUsize,
    /// Node `slot` for each slot.
    nodes: [Node; SLOTS],
    parking: P,
    data: UnsafeCell<T>,
}

// SAFETY: the line gives one guard at a time the data, so sharing the lock between threads moves
// the `T` between them and never shares it; that needs `T: Send`, as for `std::sync::Mutex`, and
// the parking is called from every taker, so it must be `Sync`. The claim is the loom models'
// (`interleavings` below): no two guards' accesses go unordered.
unsafe impl<T: ?Sized + Send, P: Sync, const SLOTS: usize> Sync for QueueLock<T, P, SLOTS> {}

/// The lock, held. Dropping it clears the held bit with a Release, and wakes the head of the line
/// if it parked.
///
/// The `PhantomData` makes the guard `Sync` only when `T` is, and `Send` only when `T` is.
///
/// Name: provisional.
#[must_use = "dropping the guard releases the lock at once"]
pub struct QueueLockGuard<'a, T: ?Sized, P: Parking, const SLOTS: usize> {
    lock: &'a QueueLock<T, P, SLOTS>,
    _data: PhantomData<&'a mut T>,
}

/// How a take entered: for the loom models and the host tests, which check the order of the line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    /// The compare-and-swap from zero: nobody held the lock and nobody was in line.
    Fast,
    /// Through the line, behind the taker in the slot given, or at its front.
    Queued { behind: Option<usize> },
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

/// Which of the two fences of the head's wake-up handshake a release makes. Every caller outside
/// the falsification model passes [`Handshake::Fenced`].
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
            word: AtomicUsize::new(0),
            head_parked: AtomicUsize::new(NOBODY),
            nodes: [const { Node::new() }; SLOTS],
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
            word: AtomicUsize::new(0),
            head_parked: AtomicUsize::new(NOBODY),
            nodes: core::array::from_fn(|_| Node::new()),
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
    /// **Take the lock for `slot`**: at once if it is free and nobody is in line, otherwise by
    /// joining the line and waiting. Takers in line enter in the order they joined, and a taker
    /// that finds anyone in line joins behind them.
    ///
    /// # Safety
    ///
    /// `slot` is below `SLOTS` (else this panics when it joins the line), and no other taker uses
    /// `slot` from the start of this call until the returned guard is dropped; that drop happens
    /// before `slot`'s next `lock`. Two takers in one slot share a node, and the line they build
    /// can admit both.
    ///
    /// Name: provisional.
    #[inline(always)]
    pub unsafe fn lock(&self, slot: usize) -> QueueLockGuard<'_, T, P, SLOTS> {
        // SAFETY: forwarded unweakened.
        unsafe { self.lock_with(slot, || {}, || {}) }.0
    }

    /// **Take the lock as [`lock`](Self::lock) does, calling `queued` once this taker holds its
    /// place**: after its compare-and-swap takes the lock, or after it joins the line and before
    /// it waits. Every taker `queued` sees enter before this one took its place before it.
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
        unsafe { self.lock_with(slot, queued, || {}) }.0
    }

    /// **Take the lock as [`lock`](Self::lock) does, calling `waiting` only if the lock is held or
    /// has takers in line when this one first looks**, before it joins the line. A caller that
    /// times contended takes starts its clock there.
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
        unsafe { self.lock_with(slot, || {}, waiting) }.0
    }

    /// The data, through exclusive access to the lock. Not available under `--cfg loom`, whose
    /// cell's `get_mut` hands out a tracked pointer rather than a reference.
    ///
    /// Name: provisional, in the standard library's spelling and meaning (`Mutex::get_mut`).
    #[cfg(not(loom))]
    pub fn get_mut(&mut self) -> &mut T {
        self.data.get_mut()
    }

    /// Take the lock, by the fast path or the line. The three public takes differ only in their
    /// two calls; the [`Entry`] is for the tests.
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
    ) -> (QueueLockGuard<'_, T, P, SLOTS>, Entry) {
        let entry = if self.take_if_free() {
            queued();
            Entry::Fast
        } else {
            Entry::Queued {
                behind: self.take_in_line(slot, queued, waiting),
            }
        };
        let guard = QueueLockGuard {
            lock: self,
            _data: PhantomData,
        };
        (guard, entry)
    }

    /// **The fast path**: the lock word from zero (free, nobody in line) to held. Acquire pairs
    /// with the Release of the last release, so this holder sees everything the last one wrote.
    #[inline(always)]
    fn take_if_free(&self) -> bool {
        self.word
            .compare_exchange(0, HELD, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
    }

    /// **Take the lock through the line**: join, wait to be the head, wait for the holder to
    /// release, take the lock and hand the front of the line on. Returns the slot this taker
    /// joined behind, if any. Cold and out of line, so an uncontended take carries none of it in
    /// its instruction stream.
    #[cold]
    #[inline(never)]
    fn take_in_line(
        &self,
        slot: usize,
        queued: impl FnOnce(),
        waiting: impl FnOnce(),
    ) -> Option<usize> {
        waiting();
        let behind = tail_slot(self.join(slot));
        queued();
        if let Some(ahead) = behind {
            self.link(slot, ahead);
            self.wait_to_be_head(slot);
        }
        let word = self.wait_for_release(slot);
        if !self.take_as_head(slot, word) {
            let next = loop {
                if let Some(next) = self.successor(slot) {
                    break next;
                }
                pause();
            };
            self.hand_over(next);
        }
        behind
    }

    /// **Join the line**: reset this slot's node, then make it the tail, keeping the held bit.
    /// Returns the lock word it replaced, whose tail, if any, is the taker this one joined behind.
    #[inline(always)]
    fn join(&self, slot: usize) -> usize {
        let node = &self.nodes[slot];
        // Reset what this node's last turn left, before any other taker can see the node: the
        // Release of the exchange below publishes the three stores.
        node.next.store(NOBODY, Ordering::Relaxed);
        node.head.store(false, Ordering::Relaxed);
        node.parked.store(false, Ordering::Relaxed);
        let mut seen = self.word.load(Ordering::Relaxed);
        loop {
            // Release publishes the reset to the taker that joins behind this one; Acquire pairs
            // with the join of the taker ahead, so its node's reset is seen before `link` writes
            // into it.
            match self.word.compare_exchange_weak(
                seen,
                (seen & HELD) | tail_word(slot),
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(replaced) => return replaced,
                Err(now) => seen = now,
            }
        }
    }

    /// **Link behind `ahead`**, so its hand-over can find this taker. Release publishes this
    /// slot's reset node to the taker ahead, which reads `next` with Acquire.
    #[inline(always)]
    fn link(&self, slot: usize, ahead: usize) {
        self.nodes[ahead]
            .next
            .store(slot_word(slot), Ordering::Release);
    }

    /// Whether the taker ahead has handed `slot` the front of the line.
    #[inline(always)]
    fn is_head(&self, slot: usize) -> bool {
        self.nodes[slot].head.load(Ordering::Acquire)
    }

    /// **Wait for the taker ahead to hand over the front of the line**: spin
    /// [`Parking::spin_limit`] steps, then, where [`Parking::can_park`] allows, set this node's
    /// `parked` and park.
    #[inline(always)]
    fn wait_to_be_head(&self, slot: usize) {
        let node = &self.nodes[slot];
        let limit = self.parking.spin_limit();
        let mut spins = 0u32;
        while !self.is_head(slot) {
            if spins < limit || !self.parking.can_park() {
                spins = spins.saturating_add(1);
                pause();
                continue;
            }
            // The waiter's half of the handshake: write `parked`, fence, read `head`. With the
            // hand-over's half, at least one of the two reads sees the other side's write.
            node.parked.store(true, Ordering::Relaxed);
            // PAIR: `hand_over`'s fence(SeqCst), between its `head` store and its `parked` load.
            fence(Ordering::SeqCst);
            if self.is_head(slot) {
                break;
            }
            self.parking.park();
        }
    }

    /// The lock word if the holder has released, or `None` while the held bit is set. Acquire
    /// pairs with the release's Release, so the head sees everything the holder wrote.
    #[inline(always)]
    fn released(&self) -> Option<usize> {
        let word = self.word.load(Ordering::Acquire);
        (word & HELD == 0).then_some(word)
    }

    /// **As the head, wait for the holder to release**: spin [`Parking::spin_limit`] steps, then,
    /// where [`Parking::can_park`] allows, write this slot into `head_parked` and park. Returns the
    /// lock word seen with the held bit clear.
    #[inline(always)]
    fn wait_for_release(&self, slot: usize) -> usize {
        let limit = self.parking.spin_limit();
        let mut spins = 0u32;
        let mut parked = false;
        let word = loop {
            if let Some(word) = self.released() {
                break word;
            }
            if spins < limit || !self.parking.can_park() {
                spins = spins.saturating_add(1);
                pause();
                continue;
            }
            // The head's half of the handshake: write `head_parked`, fence, read the held bit.
            parked = true;
            self.head_parked.store(slot_word(slot), Ordering::Relaxed);
            // PAIR: `release_to_line`'s fence(SeqCst), between its clearing of the held bit and its
            // `head_parked` load.
            fence(Ordering::SeqCst);
            if let Some(word) = self.released() {
                break word;
            }
            self.parking.park();
        };
        if parked {
            // So a later release does not wake this slot for nothing. The next head's own write
            // comes after this one: this head's `hand_over` orders the two.
            self.head_parked.store(NOBODY, Ordering::Relaxed);
        }
        word
    }

    /// **As the head, take the released lock.** If this taker is still the tail, nobody joined
    /// behind it: the word goes from its tail alone to held, and this returns `true`. Otherwise
    /// it sets the held bit, keeping the tail, and returns `false`: the line behind must be handed
    /// on. Acquire for the reason [`released`](Self::released) has it. Nobody else sets the held bit
    /// meanwhile: the fast path needs a zero word, and the tail is not zero while this taker is in
    /// line.
    ///
    /// The exchange that empties the line is also a Release, so the clearing of `head_parked` in
    /// [`wait_for_release`](Self::wait_for_release) happens before the next head's write there:
    /// that head joins after this exchange, and every write to the lock word is a
    /// read-modify-write, so its join's Acquire reads the end of this exchange's release sequence.
    /// With Acquire alone the clearing could land after that head's write and erase it, and the
    /// release that should wake it would find nobody (the loom model
    /// `a_retake_never_passes_a_waiter_already_in_line` found that execution). The hand-over orders
    /// the same two writes on the other path.
    #[inline(always)]
    fn take_as_head(&self, slot: usize, word: usize) -> bool {
        if word == tail_word(slot)
            && self
                .word
                .compare_exchange(word, HELD, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
        {
            return true;
        }
        self.word.fetch_or(HELD, Ordering::Acquire);
        false
    }

    /// The taker linked behind `slot`, once it has linked. Acquire pairs with its `link`.
    #[inline(always)]
    fn successor(&self, slot: usize) -> Option<usize> {
        word_slot(self.nodes[slot].next.load(Ordering::Acquire))
    }

    /// **Hand the front of the line to `next`, and wake it if it parked.**
    #[inline(always)]
    fn hand_over(&self, next: usize) {
        let node = &self.nodes[next];
        node.head.store(true, Ordering::Release);
        // The hand-over's half of the handshake: write `head` (above), fence, read `parked`.
        // PAIR: `wait_to_be_head`'s fence(SeqCst), between its `parked` store and its `head` load.
        fence(Ordering::SeqCst);
        if node.parked.load(Ordering::Relaxed) {
            self.parking.wake(next);
        }
    }

    /// **Release the lock.** With nobody in line, the word goes from held to zero and nobody needs
    /// waking: a taker that joins after this exchange reads the cleared bit when it looks. With
    /// anyone in line, [`release_to_line`](Self::release_to_line).
    #[inline(always)]
    fn release(&self, handshake: Handshake) {
        // Release: publish everything this holder wrote to the next holder's Acquire.
        if self
            .word
            .compare_exchange(HELD, 0, Ordering::Release, Ordering::Relaxed)
            .is_err()
        {
            self.release_to_line(handshake);
        }
    }

    /// **Release the lock to the head of the line, and wake it if it parked.** Out of line and
    /// cold for the reason [`take_in_line`](Self::take_in_line) is. `handshake` is a parameter only
    /// so the falsification model can drop the fence.
    #[cold]
    #[inline(never)]
    fn release_to_line(&self, handshake: Handshake) {
        // Release, as in `release`. Takers joining change the tail meanwhile, so this is a
        // read-modify-write, not a store.
        self.word.fetch_and(!HELD, Ordering::Release);
        // The releaser's half of the handshake: clear the held bit (above), fence, read
        // `head_parked`.
        if handshake == Handshake::Fenced {
            // PAIR: `wait_for_release`'s fence(SeqCst), between its `head_parked` store and its
            // load of the lock word.
            fence(Ordering::SeqCst);
        }
        if let Some(head) = word_slot(self.head_parked.load(Ordering::Relaxed)) {
            self.parking.wake(head);
        }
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
        self.lock.release(Handshake::Fenced);
    }
}

impl<T: ?Sized, P: Parking, const SLOTS: usize> Deref for QueueLockGuard<'_, T, P, SLOTS> {
    type Target = T;
    #[inline(always)]
    fn deref(&self) -> &T {
        // SAFETY: this guard exists only after its taker set the held bit from clear, and the bit
        // stays set until this guard's drop clears it with a Release, so no other taker enters
        // before that; `&self` ties the borrow to the guard. Checked by the loom models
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
    fn the_slot_and_tail_words_name_every_slot_and_nobody_is_none() {
        assert_eq!(word_slot(NOBODY), None);
        assert_eq!(tail_slot(0), None);
        assert_eq!(tail_slot(HELD), None);
        for slot in [0, 1, 7, usize::MAX / 64] {
            assert_eq!(word_slot(slot_word(slot)), Some(slot));
            assert_eq!(tail_word(slot) & HELD, 0, "a tail sets the held bit");
            assert_eq!(tail_slot(tail_word(slot)), Some(slot));
            assert_eq!(tail_slot(tail_word(slot) | HELD), Some(slot));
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
        waits: AtomicU32,
        parks: AtomicU32,
    }

    impl Parking for CountingParking {
        fn spin_limit(&self) -> u32 {
            // Each wait reads the bound first, so this counts waits entered.
            self.waits.fetch_add(1, Ordering::Release);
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

    /// Two waiters behind a holder: slot 1 at the front of the line, waiting for the release, and
    /// slot 2 behind it, waiting for the hand-over. The holder releases only once both are in their
    /// waits. Returns how many times the waiters parked.
    fn parks_behind_a_holder(spin_limit: u32, can_park: bool) -> u32 {
        let lock: &'static QueueLock<u32, CountingParking, 3> =
            Box::leak(Box::new(QueueLock::new(
                0,
                CountingParking {
                    spin_limit,
                    can_park,
                    waits: AtomicU32::new(0),
                    parks: AtomicU32::new(0),
                },
            )));
        let entered = |waits| {
            while lock.parking.waits.load(Ordering::Acquire) < waits {
                thread::yield_now();
            }
        };
        // SAFETY: this thread uses slot 0 and the waiters slots 1 and 2, each one guard at a time.
        let held = unsafe { lock.lock(0) };
        // SAFETY: as above.
        let front = thread::spawn(move || *unsafe { lock.lock(1) } += 1);
        entered(1);
        // SAFETY: as above.
        let behind = thread::spawn(move || *unsafe { lock.lock(2) } += 1);
        entered(2);
        drop(held);
        front.join().unwrap();
        behind.join().unwrap();
        // SAFETY: as above.
        assert_eq!(*unsafe { lock.lock(0) }, 2);
        lock.parking.parks.load(Ordering::Relaxed)
    }

    /// **A waiter spins before it parks, and parks only where it may**, at the front of the line
    /// and behind it: with the bound out of reach neither parks, and with parking refused neither
    /// parks even past a bound of 0.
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

    /// **An uncontended take is the fast path and leaves no trace**: the word is held while the
    /// guard lives and zero after, and no node is touched.
    #[test]
    fn an_uncontended_take_is_the_fast_path_and_leaves_the_word_clear() {
        bounded("uncontended takes", || {
            let lock = QueueLock::<u32, SpinOnly, 2>::new(0, SpinOnly);
            for slot in [1, 0, 0, 1] {
                // SAFETY: one thread, one guard at a time.
                let (mut guard, entry) = unsafe { lock.lock_with(slot, || {}, || {}) };
                assert_eq!(entry, Entry::Fast);
                assert_eq!(lock.word.load(Ordering::Relaxed), HELD);
                *guard += 1;
                drop(guard);
                assert_eq!(lock.word.load(Ordering::Relaxed), 0);
            }
            for node in &lock.nodes {
                assert_eq!(node.next.load(Ordering::Relaxed), NOBODY);
                assert!(!node.head.load(Ordering::Relaxed));
            }
            // SAFETY: as above.
            assert_eq!(*unsafe { lock.lock(0) }, 4);
        });
    }

    /// Parks every waiter at once and holds it parked until the test opens the gate; a wake does
    /// nothing. So a waiter stays in line, parked, for as long as the test needs.
    struct GatedParking {
        parked: std::sync::atomic::AtomicBool,
        gate: std::sync::atomic::AtomicBool,
    }

    impl Parking for GatedParking {
        fn spin_limit(&self) -> u32 {
            0
        }
        fn can_park(&self) -> bool {
            true
        }
        fn park(&self) {
            self.parked.store(true, Ordering::Release);
            while !self.gate.load(Ordering::Acquire) {
                thread::yield_now();
            }
        }
        fn wake(&self, _slot: usize) {}
    }

    /// **A newcomer never passes a waiter in line, even when the lock is free.** Slot 1 waits at
    /// the front of the line, parked; the holder releases and at once takes again from slot 0,
    /// finding the lock free but the line not empty. It must join behind slot 1, and enter after
    /// it.
    #[test]
    fn a_taker_finding_the_lock_free_joins_behind_a_waiter_in_line() {
        bounded("a newcomer behind a parked head", || {
            let lock: &'static QueueLock<Vec<usize>, GatedParking, 2> =
                Box::leak(Box::new(QueueLock::new(
                    Vec::new(),
                    GatedParking {
                        parked: std::sync::atomic::AtomicBool::new(false),
                        gate: std::sync::atomic::AtomicBool::new(false),
                    },
                )));
            // SAFETY: this thread and the retaker use slot 0, one guard at a time; the waiter
            // slot 1.
            let held = unsafe { lock.lock(0) };
            // SAFETY: as above.
            let waiter = thread::spawn(move || unsafe { lock.lock(1) }.push(1));
            while !lock.parking.parked.load(Ordering::Acquire) {
                thread::yield_now();
            }
            drop(held);
            assert_eq!(
                lock.word.load(Ordering::Relaxed),
                tail_word(1),
                "the release cleared the line, or left the lock held"
            );
            let retaker = thread::spawn(move || {
                // SAFETY: slot 0, whose guard above is dropped.
                let (mut guard, entry) = unsafe { lock.lock_with(0, || {}, || {}) };
                guard.push(0);
                entry
            });
            while tail_slot(lock.word.load(Ordering::Relaxed)) != Some(0) {
                thread::yield_now();
            }
            lock.parking.gate.store(true, Ordering::Release);
            waiter.join().unwrap();
            assert_eq!(retaker.join().unwrap(), Entry::Queued { behind: Some(1) });
            // SAFETY: both threads have joined, so slot 0 is free.
            let entered = unsafe { lock.lock(0) };
            assert_eq!(*entered, [1, 0], "the newcomer passed the waiter");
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
                        // Joined: the tail is slot 1. Not yet entered: slot 0 still holds.
                        sender
                            .send(tail_slot(mine.word.load(Ordering::Relaxed)))
                            .unwrap();
                    })
                };
                *guard += 1;
                calls
            });
            assert_eq!(
                receiver.recv().unwrap(),
                Some(1),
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
                    while tail_slot(lock.word.load(Ordering::Relaxed)) != Some(slot) {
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
    //! the happens-before edge in one property. Each taker also appends its slot and how it
    //! entered (by the fast path, or through the line behind whom), and a taker that joined behind
    //! another must enter straight after it, with no fast-path taker between. Parking is loom's own thread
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

    /// Marks, across every execution of a model, that a take went by the fast path and that one
    /// joined the line behind another taker.
    struct Paths {
        fast: &'static Reached,
        behind: &'static Reached,
    }

    /// The body of a contention model: `takers` threads, in slots `0..takers`, each take the lock
    /// and append `(slot, entry)` inside it. The list must then keep the line's order: a taker that
    /// joined behind slot `s` entered straight after `s`, with no taker (by the fast path or any
    /// other) between them. `seen[i]` marks that some taker found `i` entries already there.
    fn contend(
        takers: usize,
        seen: &'static [Reached],
        paths: &'static Paths,
        parked: &'static Reached,
        woken: &'static Reached,
    ) -> impl Fn() + Sync + Send + 'static {
        fn take(lock: &Lock<Vec<(usize, Entry)>>, slot: usize) -> usize {
            lock.parking.register(slot);
            // SAFETY: each thread of the model uses its own slot, once.
            let (mut guard, entry) = unsafe { lock.lock_with(slot, || {}, || {}) };
            let found = guard.len();
            guard.push((slot, entry));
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
            let mut before = None;
            for (slot, entry) in entered {
                match entry {
                    Entry::Fast => paths.fast.mark(),
                    Entry::Queued {
                        behind: Some(ahead),
                    } => {
                        paths.behind.mark();
                        assert_eq!(
                            before,
                            Some(ahead),
                            "slot {slot} entered other than straight after the taker it joined behind"
                        );
                    }
                    Entry::Queued { behind: None } => {}
                }
                before = Some(slot);
            }
        }
    }

    /// **Two takers never hold the lock at once**, the second sees the first's write, they enter
    /// in the order they joined, and a waiter that parks is always woken.
    #[test]
    fn two_takers_are_exclusive_ordered_and_never_lose_a_wake_up() {
        static SEEN: [Reached; 2] = [Reached::new(), Reached::new()];
        static FAST: Reached = Reached::new();
        static BEHIND: Reached = Reached::new();
        static PATHS: Paths = Paths {
            fast: &FAST,
            behind: &BEHIND,
        };
        static PARKED: Reached = Reached::new();
        static WOKEN: Reached = Reached::new();
        loom::model(contend(2, &SEEN, &PATHS, &PARKED, &WOKEN));
        FAST.assert("a take by the fast path");
        SEEN[0].assert("a taker that went first");
        SEEN[1].assert("a taker that went second, after the first's release");
        PARKED.assert("a waiter that parked");
        WOKEN.assert("a release that woke a parked waiter");
    }

    /// **The preemption bound of the three-taker and retake models**: four, the fewest at which
    /// the retake model finds the lost wake-up of an Acquire-only line-emptying exchange (see
    /// [`QueueLock::take_as_head`]). Both models finish in seconds at four; unbounded, the retake
    /// model ran for over ten minutes without finishing.
    const PREEMPTIONS: usize = 4;

    /// **Three takers never hold the lock at once**, each sees every earlier holder's write, they
    /// enter in the order they joined, and no parked waiter is left parked.
    #[test]
    fn three_takers_are_exclusive_ordered_and_never_lose_a_wake_up() {
        static SEEN: [Reached; 3] = [Reached::new(), Reached::new(), Reached::new()];
        static FAST: Reached = Reached::new();
        static BEHIND: Reached = Reached::new();
        static PATHS: Paths = Paths {
            fast: &FAST,
            behind: &BEHIND,
        };
        static PARKED: Reached = Reached::new();
        static WOKEN: Reached = Reached::new();
        let mut model = loom::model::Builder::new();
        model.preemption_bound = Some(PREEMPTIONS);
        model.check(contend(3, &SEEN, &PATHS, &PARKED, &WOKEN));
        FAST.assert("a take by the fast path");
        BEHIND.assert("a taker that joined behind another and was handed the front of the line");
        SEEN[0].assert("a taker that went first");
        SEEN[1].assert("a taker that went second");
        SEEN[2].assert("a taker that went third, after two releases");
        PARKED.assert("a waiter that parked");
        WOKEN.assert("a release that woke a parked waiter");
    }

    /// **A retake never passes a waiter already in line.** Slot 0 takes twice while slot 1 takes
    /// once, so slot 0's second fast-path attempt races slot 1's join. Slot 1 raises `JOINED` once
    /// it holds its place (`lock_queued`), and slot 0 reads it before its second take: if it was
    /// raised, slot 1 must enter before that take. Nobody is left parked and nobody enters twice.
    #[test]
    fn a_retake_never_passes_a_waiter_already_in_line() {
        static PARKED: Reached = Reached::new();
        static WOKEN: Reached = Reached::new();
        static FOUND_IN_LINE: Reached = Reached::new();
        static WENT_FIRST: Reached = Reached::new();
        let mut model = loom::model::Builder::new();
        model.preemption_bound = Some(PREEMPTIONS);
        model.check(|| {
            let shared = Arc::new((
                Lock::new(Vec::new(), parking(&PARKED, &WOKEN)),
                loom::sync::atomic::AtomicBool::new(false),
            ));
            let other = {
                let shared = Arc::clone(&shared);
                thread::spawn(move || {
                    let (lock, joined) = &*shared;
                    lock.parking.register(1);
                    // SAFETY: slot 1 on this thread alone, one guard at a time.
                    unsafe { lock.lock_queued(1, || joined.store(true, Ordering::SeqCst)) }.push(1);
                })
            };
            let twice = {
                let shared = Arc::clone(&shared);
                thread::spawn(move || {
                    let (lock, joined) = &*shared;
                    lock.parking.register(0);
                    // SAFETY: slot 0 on this thread alone, one guard at a time.
                    unsafe { lock.lock(0) }.push(0);
                    let in_line = joined.load(Ordering::SeqCst);
                    // SAFETY: as above.
                    unsafe { lock.lock(0) }.push(0);
                    in_line
                })
            };
            other.join().unwrap();
            let in_line = twice.join().unwrap();
            // SAFETY: both takers have joined, so slot 0 is free.
            let entered = unsafe { shared.0.lock(0) }.clone();
            assert_eq!(entered.len(), 3, "an update was lost");
            if in_line {
                FOUND_IN_LINE.mark();
                assert_ne!(
                    entered,
                    [0, 0, 1],
                    "the retake passed slot 1, already in line"
                );
            } else if entered == [0, 0, 1] {
                WENT_FIRST.mark();
            }
        });
        FOUND_IN_LINE.assert("a retake that found slot 1 already in line");
        WENT_FIRST.assert("a retake that went before slot 1 joined");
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

    /// The two-taker model with the releaser's fence removed: slot 1 holds, slot 0 waits at the
    /// front of the line and parks, and slot 1's release drops the fence between its clearing of
    /// the held bit and its `head_parked` load.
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
                core::mem::forget(guard);
                lock.release(Handshake::ReleaseWithoutFence);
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

    /// **The falsification.** Without the releaser's fence, C11 lets the release read
    /// `head_parked` before the waiter's write reaches it while the waiter reads the lock word
    /// before the release's write reaches it, so the waiter parks and nobody wakes it. Loom must find that execution and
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
    //! **The line, step by step.** Up to three slots each move through every step of a take and a
    //! release, in any order Kani chooses, on the crate's own steps: the fast path, the join, the
    //! link, the hand-over seen, the release seen, the take as head, the hand-over and the release.
    //! Each step is one atomic action, so every interleaving of them at that grain is one of the
    //! orders Kani chooses. Sequential: the memory model is loom's; this is the bookkeeping of the
    //! word and the nodes, which loom checks only for the runs it plays.
    //!
    //! After every step: at most one slot holds, and the held bit is set exactly when one does;
    //! the tail names the last slot to join that is still in line; and at most one slot is at the
    //! front. At every entry: a fast-path take finds nobody in line, and a take through the line
    //! is the earliest joiner still in line.

    use super::*;

    const SLOTS: usize = 3;
    const STEPS: usize = 14;

    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Idle,
        /// The fast path failed; the join comes next.
        Joining,
        /// Joined behind `ahead`, not yet linked.
        Unlinked {
            ahead: usize,
            ticket: u32,
        },
        /// Linked, waiting for the hand-over.
        Waiting {
            ticket: u32,
        },
        /// At the front, waiting for the release.
        Head {
            ticket: u32,
        },
        /// Holding, with the front of the line still to hand on.
        HandingOver,
        Holding,
    }

    impl State {
        /// The ticket of a slot in line, if it is.
        fn in_line(self) -> Option<u32> {
            match self {
                State::Unlinked { ticket, .. }
                | State::Waiting { ticket }
                | State::Head { ticket } => Some(ticket),
                _ => None,
            }
        }
    }

    /// **The line admits one holder at a time, in join order, and a fast-path take never passes a
    /// waiter**, after any sequence of steps by three slots (the module comment says how).
    ///
    /// Falsification: replayable `crates/queue_lock/falsifications/verification.the_line_admits_one_holder_in_join_order_and_the_fast_path_passes_nobody.patch`
    #[kani::proof]
    #[kani::unwind(15)]
    fn the_line_admits_one_holder_in_join_order_and_the_fast_path_passes_nobody() {
        let lock = QueueLock::<(), SpinOnly, SLOTS>::built_one_by_one((), SpinOnly);
        let mut state = [State::Idle; SLOTS];
        let mut next_ticket = 0u32;
        for _ in 0..STEPS {
            let slot: usize = kani::any();
            kani::assume(slot < SLOTS);
            let before = state;
            let earliest = before.iter().filter_map(|s| s.in_line()).min();
            state[slot] = match before[slot] {
                State::Idle => {
                    if lock.take_if_free() {
                        assert!(
                            earliest.is_none(),
                            "a fast-path take passed a waiter in line"
                        );
                        kani::cover!(next_ticket > 0, "a fast-path take after the line emptied");
                        State::Holding
                    } else {
                        State::Joining
                    }
                }
                State::Joining => {
                    next_ticket += 1;
                    let ticket = next_ticket;
                    match tail_slot(lock.join(slot)) {
                        Some(ahead) => State::Unlinked { ahead, ticket },
                        None => State::Head { ticket },
                    }
                }
                State::Unlinked { ahead, ticket } => {
                    lock.link(slot, ahead);
                    State::Waiting { ticket }
                }
                State::Waiting { ticket } => {
                    if lock.is_head(slot) {
                        assert_eq!(
                            Some(ticket),
                            earliest,
                            "a later joiner was handed the front"
                        );
                        State::Head { ticket }
                    } else {
                        State::Waiting { ticket }
                    }
                }
                State::Head { ticket } => match lock.released() {
                    Some(word) => {
                        assert_eq!(Some(ticket), earliest, "a later joiner took the lock");
                        if lock.take_as_head(slot, word) {
                            State::Holding
                        } else {
                            State::HandingOver
                        }
                    }
                    None => State::Head { ticket },
                },
                State::HandingOver => match lock.successor(slot) {
                    Some(next) => {
                        kani::cover!(true, "a hand-over");
                        lock.hand_over(next);
                        State::Holding
                    }
                    None => State::HandingOver,
                },
                State::Holding => {
                    lock.release(Handshake::Fenced);
                    State::Idle
                }
            };

            // One holder at most, and the held bit says whether there is one.
            let holders = state
                .iter()
                .filter(|s| matches!(s, State::HandingOver | State::Holding))
                .count();
            assert!(holders <= 1, "two slots hold the lock");
            let word = lock.word.load(Ordering::Relaxed);
            assert_eq!(
                word & HELD != 0,
                holders == 1,
                "the held bit disagrees with the holders"
            );

            // The tail is the last slot to join that is still in line, or nobody.
            let mut last: Option<(u32, usize)> = None;
            for (s, slot_state) in state.iter().enumerate() {
                if let Some(ticket) = slot_state.in_line()
                    && last.is_none_or(|(t, _)| ticket > t)
                {
                    last = Some((ticket, s));
                }
            }
            assert_eq!(
                tail_slot(word),
                last.map(|(_, s)| s),
                "the tail is not the last in line"
            );

            // One slot at the front at most.
            let heads = state
                .iter()
                .filter(|s| matches!(s, State::Head { .. }))
                .count();
            assert!(heads <= 1, "two slots at the front of the line");
        }
    }

    /// **The slot and tail words name exactly the slot that wrote them**: never `NOBODY`, never
    /// the held bit, for every slot a lock can have (an index into an array of 64-byte nodes).
    ///
    /// Falsification: replayable `crates/queue_lock/falsifications/verification.the_slot_and_tail_words_round_trip_every_slot.patch`
    #[kani::proof]
    fn the_slot_and_tail_words_round_trip_every_slot() {
        let slot: usize = kani::any();
        kani::assume(slot <= usize::MAX / 64);
        assert_ne!(slot_word(slot), NOBODY);
        assert_eq!(word_slot(slot_word(slot)), Some(slot));
        assert_eq!(word_slot(NOBODY), None);
        assert_ne!(tail_word(slot), 0);
        assert_eq!(tail_word(slot) & HELD, 0);
        assert_eq!(tail_slot(tail_word(slot)), Some(slot));
        assert_eq!(tail_slot(tail_word(slot) | HELD), Some(slot));
        assert_eq!(tail_slot(0), None);
        assert_eq!(tail_slot(HELD), None);
    }
}
