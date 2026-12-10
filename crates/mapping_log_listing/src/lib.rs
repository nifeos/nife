//! The lock discipline of `AddressSpace::LIST` against an address space's teardown, as a model
//! that loom searches under every interleaving. Run with `script/interleaving-check`.
//!
//! The kernel keeps one mapping log per address space under the `SPACES` lock
//! (`kernel/src/revoke.rs`). `LIST` finds the space's log there, to know the space still lives,
//! and walks the space's page tables for the next mapped page. Two paths give those tables back while `LIST` may be
//! running on another core:
//!
//! - dropping the space, which forgets its log under `SPACES` and then destroys the region its
//!   tables came from;
//! - a region reclaim (`revoke_region`), which cuts a table out of the space's walk and tombstones
//!   the records beneath it under `SPACES`, and then returns that table's region.
//!
//! Each frees after it releases `SPACES`. So a reader is safe exactly when it reads the tables
//! while it holds `SPACES` and has found the space's log there. The models in `interleavings`
//! check that rule, and a falsification witness reconstructs the shape `LIST` had before it, which
//! read the tables after releasing the lock, and passes only when loom finds it reading a page
//! already given back.
//!
//! # BUGS
//!
//! - This is a model, not the kernel's code: it reconstructs the order of lock, lookup, read and
//!   free, and loom checks that order. Nothing makes `kernel/src/revoke.rs` follow it except review
//!   and the comment on `next_mapped_page`.
//! - The model's space holds one mapping and walks two tables; the kernel's walk reads up to a
//!   budget of entries across every level, all under the same one hold.
//! - Loom models the locks' mutual exclusion; it says nothing about whether
//!   `InterruptSafeMutualExclusionLock` delivers it (`nifeos/record:notes/interleaving.md`).
//!
//! Name: provisional, minted 2026-12-09 (UTC) by lane/address-space-list-bounded.

#![no_std]

#[cfg(loom)]
extern crate std;

#[cfg(loom)]
mod interleavings;
