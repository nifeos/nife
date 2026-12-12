//! The one node every host test and proof in this crate queues, and the helpers that mint its
//! token.
//!
//! A token is sound under two obligations, `Unqueued::new`'s: the node outlives every queue it
//! joins, and nothing names it outside the token while it is queued. Every caller meets them the
//! same way, so they are stated here once:
//!
//! - The node is declared before the object that queues it, so Rust drops the object first and a
//!   node parked when a test or harness ends was valid for all of its time there.
//! - The node is on no queue and is minted once, from the pointer every other access to it
//!   derives from (`Unqueued::new`'s provenance clause).
//!
//! The address wait tests keep a node of their own, because theirs carries the key it waits on.
//!
//! Name: provisional, minted 2026-11-20 (UTC) by 1095-ipc-outstanding-findings. Considered:
//! `test_support`, which says less about what the module holds.

use intrusive_queue::Link;

use super::*;

/// A minimal node: a link, and the arrival stamp a rendezvous gives a queued sender.
pub(crate) struct N {
    link: Link<N>,
    arrival: u64,
}

impl N {
    pub(crate) fn new() -> Self {
        N {
            link: Link::new(),
            arrival: 0,
        }
    }
}

// SAFETY: `arrival` projects to the one `arrival` field by `&raw mut` and forms no reference to
// the node, which is the whole of the `Arrival` contract.
unsafe impl Arrival for N {
    unsafe fn arrival(this: NonNull<Self>) -> NonNull<u64> {
        // SAFETY: as for `link` below.
        unsafe { NonNull::new_unchecked(&raw mut (*this.as_ptr()).arrival) }
    }
}

// SAFETY: `link` projects to the one `link` field by `&raw mut` and forms no reference to the
// node, which is the whole of the `Node` contract. A host test's count of the call touches only a
// thread-local counter.
unsafe impl Node for N {
    unsafe fn link(this: NonNull<Self>) -> NonNull<Link<Self>> {
        #[cfg(test)]
        LINKS_REACHED.set(LINKS_REACHED.get() + 1);
        // SAFETY: `this` points to a live `N` (the caller's promise under `Node::link`), so the
        // projection stays inside it, and a field of a non-null pointer is non-null.
        unsafe { NonNull::new_unchecked(&raw mut (*this.as_ptr()).link) }
    }
}

#[cfg(test)]
std::thread_local! {
    /// How many times a queue has reached a node's link on this thread: the measure of a walk,
    /// since a queue reaches a link for every node it passes.
    ///
    /// Name: provisional, minted 2026-12-10 (UTC) by notification-unbind-constant-time.
    /// Considered: `LINK_READS`, which also counts writes.
    pub(crate) static LINKS_REACHED: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}

/// Mint `n`'s token, from `&raw mut` on a proof's local rather than from a reference.
///
/// # Safety
/// `n` is `&raw mut` on a local that meets the module's two obligations and is not named again.
#[cfg(kani)]
pub(crate) unsafe fn mint(n: *mut N) -> Unqueued<N> {
    // SAFETY: this function's own contract is `Unqueued::new`'s, and `&raw mut` on a local is
    // never null.
    unsafe { Unqueued::new(NonNull::new_unchecked(n)) }
}

/// A host test's node, owned through the pointer `Box::into_raw` returned. Every access, the
/// token's and the test's, derives from that one pointer, and dropping it frees the node.
#[cfg(test)]
pub(crate) struct Owned(NonNull<N>);

#[cfg(test)]
impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the pointer came from `Box::into_raw` in `node`, and is freed only here.
        drop(unsafe { Box::from_raw(self.0.as_ptr()) });
    }
}

#[cfg(test)]
impl core::ops::Deref for Owned {
    type Target = N;
    fn deref(&self) -> &N {
        // SAFETY: live until `drop`; the reference is the test's, taken between queue
        // operations.
        unsafe { self.0.as_ref() }
    }
}

#[cfg(test)]
impl core::ops::DerefMut for Owned {
    fn deref_mut(&mut self) -> &mut N {
        // SAFETY: as `deref`.
        unsafe { self.0.as_mut() }
    }
}

/// A fresh boxed node.
#[cfg(test)]
pub(crate) fn node() -> Owned {
    Owned(NonNull::new(Box::into_raw(Box::new(N::new()))).unwrap())
}

/// Mint a boxed node's token. Every test calls this once per node, on a node declared before the
/// object that queues it.
#[cfg(test)]
pub(crate) fn token(n: &mut Owned) -> Unqueued<N> {
    // SAFETY: the module's two obligations, which the test's declaration order and its one call
    // per node meet, and the pointer is the one every other access derives from.
    unsafe { Unqueued::new(n.0) }
}
