//! **Address wait queues: threads parked on a word, found again by its key** (milestone 812
//! (`std::thread::spawn` runs real threads in one address space), §269 (how threads share a
//! process) fork 2).
//!
//! An address wait (Linux calls it a fast user-space mutex, "futex") is a key, `(address_space, virtual_address)`, not an object. This module is the queuing: buckets of
//! intrusive FIFOs, oldest waiter first within a key, with each waiter's key read back through
//! `key_of` because keys collide in a bucket. The kernel side is `kernel/src/sched/address_wait.rs`; see
//! `nifeos/record:notes/address-wait.md` and `notes/inter-process-communication.md`.
//!
//! # Examples
//!
//! ```
//! use core::ptr::NonNull;
//! use intrusive_queue::{Link, Node, Unqueued};
//! use inter_process_communication::address_wait::{AddressWaitTable, Key};
//!
//! struct Thread { link: Link<Thread>, key: Key }
//! // SAFETY: `link` projects to the `link` field by `&raw mut` and does nothing else.
//! unsafe impl Node for Thread {
//!     unsafe fn link(this: NonNull<Self>) -> NonNull<Link<Self>> {
//!         // SAFETY: `this` is live (the caller's promise), so its field's address is non-null.
//!         unsafe { NonNull::new_unchecked(&raw mut (*this.as_ptr()).link) }
//!     }
//! }
//! let word = Key { address_space: 7, virtual_address: 0x1000 };
//! let mut a = Thread { link: Link::new(), key: word };
//! // The token's pointer comes from the place itself, and `a` is not named again.
//! let pointer_a = NonNull::new(&raw mut a).unwrap();
//! let mut address_waits: AddressWaitTable<Thread, 4> = AddressWaitTable::new();
//! // SAFETY: `a` is a live local declared before `address_waits`, on no queue, minted once.
//! address_waits.park(word, unsafe { Unqueued::new(pointer_a) });
//! // SAFETY: every queued pointer is the live `Thread` above.
//! let mut woken = address_waits.take(word, usize::MAX, |t| unsafe { t.as_ref().key });
//! assert!(woken.pop_front().is_some_and(|t| t == pointer_a));
//! ```
//!
//! # BUGS
//!
//! - A wake that finds fewer than `count` waiters walks its whole bucket, and so does one whose
//!   last waiter is at the back, so its cost is bounded by the bucket's length, not by the number
//!   woken. The bucket is a fixed hash of the key, so a program can park many of its own threads
//!   on words that share one bucket and then wake a word in it: each such wake walks every one of
//!   them, at most `MAXIMUM_THREADS` in the kernel, under whatever lock the caller holds over this
//!   table (the kernel's is `IPC_TABLES`, so the walk delays every core's IPC). A secret per-boot
//!   hash would not help, since the waiters and the wake can all be the one program's. The fix is
//!   FreeBSD umtx's: a lock per bucket, so a long chain delays only its own callers, and the
//!   compare-and-park argument redone for it under a loom model.
//!
//! Name: ratified 2026-11-21 (UTC). The module and `AddressWaitTable` say what the queues are for, a wait on an
//! address, and not the Linux word for it. `AddressWaitTable` names the thing (a plural noun named
//! a collection of objects, and an address wait is a key). `Key::address_space` and
//! `Key::virtual_address` say which kind of name and which kind of address the fields hold.
//! `BUCKETS` is the word the documentation uses for the const parameter. `len` is the standard
//! library's spelling of a count, and `waiter_count` counts the waiters under one key. Refused:
//! keeping the plural noun, and `waiters` for the per-key count.

use core::ptr::NonNull;

use intrusive_queue::{Node, Queue, Unqueued};

/// **What a waiter is parked under**: the address space it waits in, by the kernel's generational
/// name for it, and the virtual address of the 32-bit word in that space.
///
/// Name: ratified 2026-11-21 (UTC).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    /// The address space's name, as `kernel::user`'s registry hands it out.
    pub address_space: u64,
    /// The word's virtual address in that space, 4-aligned, which the caller checks: nothing in
    /// the type enforces it.
    pub virtual_address: u64,
}

/// **The wait queues**, `BUCKETS` buckets of intrusive FIFOs.
///
/// Name: ratified 2026-11-21 (UTC). A table of address wait queues, named for the thing; the module header
/// gives what was refused.
#[doc(alias = "futex")]
pub struct AddressWaitTable<T: Node, const BUCKETS: usize> {
    buckets: [Queue<T>; BUCKETS],
}

impl<T: Node, const BUCKETS: usize> Default for AddressWaitTable<T, BUCKETS> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Node, const BUCKETS: usize> AddressWaitTable<T, BUCKETS> {
    /// No one waiting on anything.
    ///
    /// Name: ratified 2026-11-21 (UTC).
    pub const fn new() -> Self {
        Self {
            buckets: {
                const {
                    assert!(
                        BUCKETS > 0,
                        "an address wait table needs at least one bucket"
                    );
                };
                [const { Queue::new() }; BUCKETS]
            },
        }
    }

    /// The bucket `key` hashes to. Fibonacci hashing over both halves of the key: the address's low
    /// two bits are always zero and its page offset is shared by every word at the same place in
    /// different pages, so the multiply has to spread the high bits down.
    fn bucket(key: Key) -> usize {
        const GOLDEN: u64 = 0x9E37_79B9_7F4A_7C15;
        let mixed = (key.virtual_address >> 2) ^ key.address_space.wrapping_mul(GOLDEN);
        (mixed.wrapping_mul(GOLDEN) >> 32) as usize % BUCKETS
    }

    /// **Park `waiter` under `key`**, at the back of its bucket.
    ///
    /// Name: ratified 2026-11-21 (UTC).
    pub fn park(&mut self, key: Key, waiter: Unqueued<T>) {
        self.buckets[Self::bucket(key)].push_back(waiter);
    }

    /// **Take up to `maximum` waiters parked under `key`**, first parked first, and hand them back
    /// as a queue of their own so the caller can wake each one without holding a borrow of this
    /// table. Waiters under other keys in the same bucket stay, in their order.
    ///
    /// The walk stops at the `maximum`th waiter taken: it visits the waiters ahead of it in the
    /// bucket and none behind, so a wake that finds its waiters near the front costs that much and
    /// not the bucket's length. A wake that finds fewer than `maximum` still walks the whole
    /// bucket (the module's BUGS).
    ///
    /// Name: ratified 2026-11-21 (UTC).
    pub fn take(
        &mut self,
        key: Key,
        maximum: usize,
        key_of: impl Fn(NonNull<T>) -> Key,
    ) -> Queue<T> {
        let bucket = &mut self.buckets[Self::bucket(key)];
        let mut taken = Queue::new();
        let mut passed = Queue::new();
        while taken.len() < maximum {
            let Some(waiter) = bucket.pop_front() else {
                break;
            };
            if key_of(waiter.as_non_null()) == key {
                taken.push_back(waiter);
            } else {
                passed.push_back(waiter);
            }
        }
        // The waiters passed over go back in front of the ones the walk never reached, so the
        // bucket keeps its order.
        passed.append(bucket);
        *bucket = passed;
        taken
    }

    /// **Unlink one waiter**, the teardown of a thread that will never be woken (its region is being
    /// destroyed). `None` if it was not parked under `key`.
    ///
    /// Name: ratified 2026-11-21 (UTC).
    pub fn remove(&mut self, key: Key, victim: NonNull<T>) -> Option<Unqueued<T>> {
        self.buckets[Self::bucket(key)].remove(victim)
    }

    /// **How many waiters are linked anywhere in the table**, whatever key they are under or
    /// whether they still have one. What catches a teardown that forgot to unlink a thread: a dead
    /// TCB has no key to count it by, but it is still a link.
    ///
    /// Name: ratified 2026-11-21 (UTC). The standard library's spelling of a count.
    pub fn len(&self) -> usize {
        self.buckets.iter().map(Queue::len).sum()
    }

    /// **Whether no waiter is linked anywhere in the table**, the pair of [`len`](Self::len).
    ///
    /// Name: ratified 2026-11-21 (UTC). The standard library's spelling, which a public `len` brings with it.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// How many waiters are parked under `key`. For tests and diagnostics; a wake does not need it.
    /// A read-only walk of the key's bucket, which leaves every queue as it was.
    ///
    /// Name: ratified 2026-11-21 (UTC).
    pub fn waiter_count(&self, key: Key, key_of: impl Fn(NonNull<T>) -> Key) -> usize {
        self.buckets[Self::bucket(key)]
            .iter()
            .filter(|&waiter| key_of(waiter) == key)
            .count()
    }
}

#[cfg(test)]
mod tests {
    use intrusive_queue::Link;

    use super::*;

    struct T {
        link: Link<T>,
        key: Key,
    }

    // SAFETY: `link` projects to the one `link` field by `&raw mut`, forms no reference to the
    // node and does nothing else, which is the whole of the `Node` contract.
    unsafe impl Node for T {
        unsafe fn link(this: NonNull<Self>) -> NonNull<Link<Self>> {
            // SAFETY: `this` points to a live `T` (the caller's promise under `Node::link`), so
            // the projection stays inside it, and a field of a non-null pointer is non-null.
            unsafe { NonNull::new_unchecked(&raw mut (*this.as_ptr()).link) }
        }
    }

    fn key(address_space: u64, virtual_address: u64) -> Key {
        Key {
            address_space,
            virtual_address,
        }
    }

    /// A one-bucket table forces every key to collide, which is the case the key check exists for.
    type OneBucket = AddressWaitTable<T, 1>;

    fn key_of(t: NonNull<T>) -> Key {
        // SAFETY: every pointer these tests queue is one of the test's own live locals.
        unsafe { t.as_ref().key }
    }

    /// A pointer to each element of `threads`, all derived from the one pointer to the array, so
    /// a token minted from one is not invalidated by a later access (`Unqueued::new`'s provenance
    /// clause). The caller passes `&raw mut` on its local and does not name the local again.
    fn element_pointers<const N: usize>(threads: *mut [T; N]) -> Vec<NonNull<T>> {
        (0..N)
            .map(|i| NonNull::new(threads.cast::<T>().wrapping_add(i)).unwrap())
            .collect()
    }

    fn park_all(f: &mut OneBucket, threads: &[NonNull<T>]) {
        for &t in threads {
            // SAFETY: a live local of the caller's, on no queue, minted once from the pointer
            // every other access to it derives from.
            f.park(key_of(t), unsafe { Unqueued::new(t) });
        }
    }

    fn drain(mut q: Queue<T>) -> usize {
        let mut n = 0;
        while q.pop_front().is_some() {
            n += 1;
        }
        n
    }

    #[test]
    fn a_wake_takes_only_its_own_key_in_order_and_at_most_maximum() {
        let a = key(1, 0x1000);
        let b = key(1, 0x1004);
        let c = key(2, 0x1000); // the same address in another space is another address wait
        let mut threads = [a, b, a, c, a].map(|key| T {
            link: Link::new(),
            key,
        });
        let pointers = element_pointers(&raw mut threads);
        let mut f = OneBucket::new();
        park_all(&mut f, &pointers);
        assert_eq!(f.len(), 5);
        assert_eq!(f.waiter_count(a, key_of), 3);

        let mut two = f.take(a, 2, key_of);
        assert!(two.pop_front().is_some_and(|t| t == pointers[0]));
        assert!(two.pop_front().is_some_and(|t| t == pointers[2]));
        assert!(two.pop_front().is_none());
        assert_eq!(f.waiter_count(a, key_of), 1);
        assert_eq!(f.waiter_count(b, key_of), 1);
        assert_eq!(f.waiter_count(c, key_of), 1);

        // The collided keys kept their order around the ones taken.
        assert_eq!(drain(f.take(c, usize::MAX, key_of)), 1);
        assert_eq!(drain(f.take(a, usize::MAX, key_of)), 1);
        assert_eq!(drain(f.take(b, 0, key_of)), 0, "max 0 takes nothing");
        assert_eq!(drain(f.take(b, 1, key_of)), 1);
        assert_eq!(drain(f.take(a, usize::MAX, key_of)), 0);
        assert_eq!(f.len(), 0);
        assert!(f.is_empty());
    }

    #[test]
    fn remove_unlinks_exactly_the_victim() {
        let a = key(1, 0x2000);
        let mut threads = [a, a, a].map(|key| T {
            link: Link::new(),
            key,
        });
        let pointers = element_pointers(&raw mut threads);
        let mut f = OneBucket::new();
        assert!(f.is_empty(), "a new table has no waiter");
        park_all(&mut f, &pointers);
        assert!(!f.is_empty(), "a table with parked waiters is not empty");
        assert!(f.remove(a, pointers[1]).is_some_and(|t| t == pointers[1]));
        assert!(
            f.remove(a, pointers[1]).is_none(),
            "a second remove finds nothing"
        );
        let mut rest = f.take(a, usize::MAX, key_of);
        assert!(rest.pop_front().is_some_and(|t| t == pointers[0]));
        assert!(rest.pop_front().is_some_and(|t| t == pointers[2]));
        assert!(rest.pop_front().is_none());
    }

    /// How many times the queue has projected to a node's link since the counter was reset: one
    /// per node a walk steps through, and a bounded number per push or pop.
    static LINKS_READ: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

    /// A node that counts the queue's every step through it, for the cost test.
    struct Counted {
        link: Link<Counted>,
        key: Key,
    }

    // SAFETY: `link` projects to the one `link` field by `&raw mut` and forms no reference to the
    // node; the count it bumps is a static, not part of the node.
    unsafe impl Node for Counted {
        unsafe fn link(this: NonNull<Self>) -> NonNull<Link<Self>> {
            LINKS_READ.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            // SAFETY: as `T`'s.
            unsafe { NonNull::new_unchecked(&raw mut (*this.as_ptr()).link) }
        }
    }

    /// **A wake that has taken its `maximum` stops walking.** One waiter on the woken word at the
    /// front of a bucket, a thousand on other words behind it: taking one costs a handful of link
    /// steps, not a thousand, and the thousand stay in their order.
    ///
    /// Before the walk stopped, `take` handed the whole bucket to `extract_if`, which stepped
    /// through every waiter in it, so this read more than a thousand links.
    #[test]
    fn a_wake_stops_walking_once_it_has_taken_its_maximum() {
        const BEHIND: usize = 1000;
        let woken = key(1, 0x3000);
        let mut threads: Vec<Counted> = (0..=BEHIND)
            .map(|i| Counted {
                link: Link::new(),
                key: if i == 0 {
                    woken
                } else {
                    key(1, 0x4000 + 4 * i as u64)
                },
            })
            .collect();
        let base = threads.as_mut_ptr();
        let pointers: Vec<NonNull<Counted>> = (0..=BEHIND)
            .map(|i| NonNull::new(base.wrapping_add(i)).unwrap())
            .collect();
        // SAFETY: every pointer is an element of `threads`, which outlives the table.
        let key_of = |t: NonNull<Counted>| unsafe { (*t.as_ptr()).key };
        let mut f: AddressWaitTable<Counted, 1> = AddressWaitTable::new();
        for &t in &pointers {
            // SAFETY: a live element of `threads`, on no queue, minted once from the pointer
            // every other access to it derives from.
            f.park(key_of(t), unsafe { Unqueued::new(t) });
        }

        LINKS_READ.store(0, core::sync::atomic::Ordering::Relaxed);
        let mut one = f.take(woken, 1, key_of);
        let steps = LINKS_READ.load(core::sync::atomic::Ordering::Relaxed);
        assert!(
            steps <= 8,
            "taking the front waiter of a bucket of {} stepped through {steps} links",
            BEHIND + 1,
        );
        assert!(one.pop_front().is_some_and(|t| t == pointers[0]));
        assert!(one.pop_front().is_none());

        // The rest kept their order: each comes back first when its own word is woken.
        for &t in &pointers[1..] {
            let mut next = f.take(key_of(t), 1, key_of);
            assert!(next.pop_front().is_some_and(|n| n == t));
        }
        assert!(f.is_empty());
        drop(threads);
    }

    #[test]
    fn keys_spread_over_the_buckets() {
        // Consecutive words of one page, and one word in each of many spaces, are the two shapes a
        // real program makes. Neither should land in one bucket.
        let mut hit = [false; 64];
        for i in 0..64 {
            hit[AddressWaitTable::<T, 64>::bucket(key(9, 0x4000 + 4 * i))] = true;
        }
        assert!(hit.iter().filter(|&&h| h).count() > 32);
        let mut hit = [false; 64];
        for s in 0..64 {
            hit[AddressWaitTable::<T, 64>::bucket(key(s << 32 | 3, 0x4000))] = true;
        }
        assert!(hit.iter().filter(|&&h| h).count() > 32);
    }
}
