//! The kinds of kernel object a page can be retyped into.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/split-memory-regions-table, for `table::object_kind`, a child of the
//! table module that the split of `table.rs` cut along its seams,
//! under §282 (when a file is split, the parent becomes an index).

#[cfg(doc)]
use super::Ceilings;

/// **Which kind of kernel object a page was retyped into**, so the region can say afterwards what
/// its pages were spent on.
///
/// Name: provisional.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ObjectKind {
    /// An inter-process communication rendezvous (`moho_abi::object_type::RENDEZVOUS`).
    Rendezvous,
    /// An address space's root table (`moho_abi::object_type::ADDRESS_SPACE`).
    AddressSpace,
    /// A thread control block (`moho_abi::object_type::THREAD_CONTROL_BLOCK`).
    Thread,
    /// A page of the kernel's own object pool (the kernel's pool), whose contents change kind as
    /// pages are recycled, so no finer count would stay true.
    KernelPool,
    /// A notification object (`moho_abi::object_type::NOTIFICATION`). Counted, and not yet reported by any
    /// `moho_abi::usage` record: the ratified records predate this object kind (see that module's BUGS).
    Notification,
    /// A timer object (`moho_abi::object_type::TIMER`), counted and unreported for the same reason.
    Timer,
    /// A process (`moho_abi::object_type::PROCESS`), counted and unreported for the same reason.
    Process,
}

impl ObjectKind {
    /// Every kind, in [`Ceilings`] order. A new kind is one more entry here and its variant; the
    /// counts and the proofs follow this list.
    ///
    /// Name: provisional.
    pub const ALL: [ObjectKind; 7] = [
        ObjectKind::Rendezvous,
        ObjectKind::AddressSpace,
        ObjectKind::Thread,
        ObjectKind::KernelPool,
        ObjectKind::Notification,
        ObjectKind::Timer,
        ObjectKind::Process,
    ];
    pub(super) const COUNT: usize = Self::ALL.len();
}
