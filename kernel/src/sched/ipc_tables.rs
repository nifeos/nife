//! The tables behind `IPC_TABLES`: [`IpcTables`] itself, the one lock it sits behind, the limits
//! that size it ([`MAXIMUM_THREADS`], [`MAXIMUM_RENDEZVOUS`], the address wait buckets and the kernel's
//! endpoint chunks), and the rendezvous-pressure instrument. See
//! nifeos/record:notes/ipc-tables-lock-inventory.md.
//!
//! The fields are `pub(super)`, which in a child of `sched` reaches `sched` and its children, the
//! set §271 (the scheduler file splits into submodules of `sched`) keeps the table to. The
//! functions that read the tables on the IPC fastpath are in `sched.rs`, beside `schedule`.
//!
//! Name: provisional (lane maintainer/near-ceiling-splits, 2026-10-12 UTC), for the module and the
//! file.

use inter_process_communication::address_wait::AddressWaitTable;

use super::*;

/// A synchronous IPC rendezvous point: the two wait queues and the pending-signal count.
///
/// The state machine is the `inter_process_communication` crate, which proves its one invariant,
/// "at most one wait queue is ever non-empty" (§14 (the project's direction),
/// nifeos/record:notes/verification.md); the kernel's IPC functions add only the bookkeeping the queues cannot
/// express. A wait-queue entry is the TCB itself, threaded through the run queues' link, so
/// blocking cannot allocate and a thread waits on one rendezvous at a time. The pointers' contract
/// is at [`thread_control_block_ptr`].
pub(super) type Rendezvous = inter_process_communication::Rendezvous<Thread>;

/// The most threads that can be alive at once, whole machine: a documented limit of the image, so
/// spawn past it fails cleanly, as out-of-memory does. Several times the peak [`PEAK_THREADS`]
/// reports, which leaves room for many more concurrent programs than the boot runs. What scales
/// with it, and why 1024, are in nifeos/record:notes/ipc-tables-lock-inventory.md ("What the tables hold").
///
/// # BUGS
///
/// - Revocation still scans every live thread; milestone 183 (a physical-range index for
///   capability holders) is the structural fix.
/// - The peak is a whole-boot high-water and cannot name the test that pushed it.
/// - A thread slot retires after 2^32 - 1 occupants (`generational_table` saturates rather than
///   wrap), and a spawn loop at the fastest measured rate retires one about every 93 minutes, all
///   1,024 in about 66 days, after which spawn fails until the next boot. Nothing sizes this
///   table, or the other generational tables, against that time; notes/generational-names.md has
///   the measurements.
/// - The tables sit in `.data` and not `.bss` (each static is not all zero bytes), and
///   [`EMPTY_INSTALLED_TABLES`] is a second copy in `.rodata`. At these sizes that is about half a megabyte
///   of the loaded image on each architecture. Zero-initialized storage beside the lock would put
///   the tables in `.bss` and drop the copy.
///
/// Name: ratified 2026-10-27 (#2797).
pub const MAXIMUM_THREADS: usize = 1024;

// Locks that guard struct fields in this file:
//     T    `IPC_TABLES`

pub(super) struct IpcTables {
    /// The thread table: generational names over page-resident TCBs. See [`Threads`] and
    /// nifeos/record:notes/thread-control-block.md.
    pub(super) threads: Threads, // [T]
    /// The rendezvous registry: generational name to the physical address of the page the
    /// rendezvous lives at, retyped from a region that stays pinned while it lives.
    pub(super) rendezvous_table:
        generational_table::Table<RendezvousPageAddress, MAXIMUM_RENDEZVOUS>, // [T]
    /// The kernel's current object chunk, where its own endpoints (boot services, tests) are
    /// retyped from. Carved on the first [`create_rendezvous`] and replaced when it fills; a filled
    /// chunk's handle is forgotten, because no path tears a kernel chunk down.
    pub(super) kernel_ep_region: Option<u64>, // [T]
    /// How many chunks have been carved, so growth is bounded.
    pub(super) kernel_ep_chunks: usize, // [T]
    /// The notification registry (§101 (notification objects)): name to the page a
    /// [`NotificationPage`] lives at, retyped from its creator's region.
    pub(super) notification_table:
        generational_table::Table<NotificationPageAddress, MAXIMUM_NOTIFICATIONS>, // [T]
    /// The timer registry (§147 (a timer a userspace service cannot hold)): name to the page a
    /// [`TimerPage`] lives at. The expiry walk iterates it.
    pub(super) timer_table: generational_table::Table<TimerPageAddress, MAXIMUM_TIMERS>, // [T]
    /// The address wait queues (§269 (how threads share a process) fork 2): threads parked in
    /// `AddressSpace::WAIT`, by `(space, address)`. Under this lock so that the check of the word,
    /// the park, and a waker's take are one order. See `address_wait.rs`.
    pub(super) address_waits: AddressWaitTable<Thread, ADDRESS_WAIT_BUCKETS>, // [T]
    /// The process registry: name to the physical address of a process's page.
    pub(super) processes:
        generational_table::Table<ProcessPageAddress, { process::MAXIMUM_PROCESSES }>, // [T]
}

/// How many buckets the address wait table hashes into: a wake walks one, four waiters each on average
/// with the machine full. Twenty-four bytes each.
pub(super) const ADDRESS_WAIT_BUCKETS: usize = 64;

/// The most endpoints that can exist at once: the registry's bound.
pub(crate) const MAXIMUM_RENDEZVOUS: usize = 2048;

/// The most rendezvous that were ever live at once on this boot, and how many of those sat on the
/// kernel's own chunks, which only rises. [`MAXIMUM_RENDEZVOUS`]'s instrument; it reports and does
/// not gate. The measured peaks are in nifeos/record:notes/ipc-tables-lock-inventory.md.
///
/// Updated at the one insert, under `IPC_TABLES`.
pub(super) static PEAK_RENDEZVOUS: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);
pub(super) static KERNEL_CHUNK_RENDEZVOUS: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);

/// `(peak live, created on kernel chunks so far)`: see [`PEAK_RENDEZVOUS`]. Printed by the test
/// suite's closing summary.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))] // the closing summary is the only reader
pub fn rendezvous_pressure() -> (usize, usize) {
    (
        PEAK_RENDEZVOUS.load(Ordering::Relaxed),
        KERNEL_CHUNK_RENDEZVOUS.load(Ordering::Relaxed),
    )
}

/// A rendezvous's name: a generational `slots` name over the rendezvous registry, what an
/// `Object::Rendezvous` capability carries. `u64` like a `ThreadId`, and stale-safe the same way.
pub type RendezvousId = u64;

/// The physical address of the page a rendezvous lives at: the entry type of the rendezvous table, and a type of
/// its own so that a name of one of the four registries is refused by the other three. One word,
/// like the bare `u64` it replaces (`repr(transparent)`).
///
/// Name: provisional. Considered `RendezvousPage` and its kin, which the page structs already
/// hold, and `RendezvousEntry`, which says where it is used and not what it holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub(super) struct RendezvousPageAddress(u64);

impl RendezvousPageAddress {
    /// The entry for the page at physical address `phys`.
    #[inline(always)]
    pub(super) const fn new(phys: u64) -> Self {
        Self(phys)
    }

    /// The physical address of the page.
    #[inline(always)]
    pub(super) const fn address(self) -> u64 {
        self.0
    }
}

/// The physical address of the page a notification lives at: the entry type of the notification table, and a type of
/// its own so that a name of one of the four registries is refused by the other three. One word,
/// like the bare `u64` it replaces (`repr(transparent)`).
///
/// Name: provisional. Considered `RendezvousPage` and its kin, which the page structs already
/// hold, and `RendezvousEntry`, which says where it is used and not what it holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub(super) struct NotificationPageAddress(u64);

impl NotificationPageAddress {
    /// The entry for the page at physical address `phys`.
    #[inline(always)]
    pub(super) const fn new(phys: u64) -> Self {
        Self(phys)
    }

    /// The physical address of the page.
    #[inline(always)]
    pub(super) const fn address(self) -> u64 {
        self.0
    }
}

/// The physical address of the page a timer lives at: the entry type of the timer table, and a type of
/// its own so that a name of one of the four registries is refused by the other three. One word,
/// like the bare `u64` it replaces (`repr(transparent)`).
///
/// Name: provisional. Considered `RendezvousPage` and its kin, which the page structs already
/// hold, and `RendezvousEntry`, which says where it is used and not what it holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub(super) struct TimerPageAddress(u64);

impl TimerPageAddress {
    /// The entry for the page at physical address `phys`.
    #[inline(always)]
    pub(super) const fn new(phys: u64) -> Self {
        Self(phys)
    }

    /// The physical address of the page.
    #[inline(always)]
    pub(super) const fn address(self) -> u64 {
        self.0
    }
}

/// The physical address of the page a process lives at: the entry type of the process table, and a type of
/// its own so that a name of one of the four registries is refused by the other three. One word,
/// like the bare `u64` it replaces (`repr(transparent)`).
///
/// Name: provisional. Considered `RendezvousPage` and its kin, which the page structs already
/// hold, and `RendezvousEntry`, which says where it is used and not what it holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub(super) struct ProcessPageAddress(u64);

impl ProcessPageAddress {
    /// The entry for the page at physical address `phys`.
    #[inline(always)]
    pub(super) const fn new(phys: u64) -> Self {
        Self(phys)
    }

    /// The physical address of the page.
    #[inline(always)]
    pub(super) const fn address(self) -> u64 {
        self.0
    }
}

/// A system-call word is a name of exactly one table, and the four tables' names are four types.
/// Each of these impls would conflict with another if two registries shared an entry type, so the
/// tree stops building the moment they do. (The kernel library sets `doctest = false`, so a
/// `compile_fail` doctest cannot run here; a conflicting impl is the compile-time check that can.)
trait NamesOneTable {}
impl NamesOneTable for Key<RendezvousPageAddress> {}
impl NamesOneTable for Key<NotificationPageAddress> {}
impl NamesOneTable for Key<TimerPageAddress> {}
impl NamesOneTable for Key<ProcessPageAddress> {}

const _: () = {
    const fn names_one_table<T: NamesOneTable>() {}
    names_one_table::<Key<RendezvousPageAddress>>();
    names_one_table::<Key<NotificationPageAddress>>();
    names_one_table::<Key<TimerPageAddress>>();
    names_one_table::<Key<ProcessPageAddress>>();
};

/// The rendezvous table's typed name for a [`RendezvousId`]: the system-call word, converted at the
/// boundary with `from_bits`. Each id is still a `u64` across the kernel; each adapter goes when
/// its id is the table's `Key` itself.
#[inline(always)]
pub(super) const fn rendezvous_entry(id: RendezvousId) -> Key<RendezvousPageAddress> {
    Key::from_bits(id)
}

/// The notification table's typed name for a notification's id. See [`rendezvous_entry`].
#[inline(always)]
pub(super) const fn notification_entry(id: u64) -> Key<NotificationPageAddress> {
    Key::from_bits(id)
}

/// The timer table's typed name for a timer's id. See [`rendezvous_entry`].
#[inline(always)]
pub(super) const fn timer_entry(id: u64) -> Key<TimerPageAddress> {
    Key::from_bits(id)
}

/// The process table's typed name for a process id. See [`rendezvous_entry`].
#[inline(always)]
pub(super) const fn process_entry(pid: u64) -> Key<ProcessPageAddress> {
    Key::from_bits(pid)
}

/// The pages in one of the kernel's rendezvous chunks: a batch size, not a ceiling, since
/// [`create_rendezvous`] carves another when one fills. A normal boot carves one chunk of 128 KiB.
pub(super) const KERNEL_EP_CHUNK_PAGES: u64 = 32;

/// How many chunks the kernel will carve before refusing, derived so the chunks can host
/// [`MAXIMUM_RENDEZVOUS`] one-page endpoints: exhaustion always reports the registry full.
pub(super) const MAXIMUM_KERNEL_EP_CHUNKS: usize =
    MAXIMUM_RENDEZVOUS.div_ceil(KERNEL_EP_CHUNK_PAGES as usize);

/// The lock over every table in [`IpcTables`].
///
/// Ranked above the allocators, because the reaper (`finish_switch`) drops a dead `Thread` while
/// holding it and that drop frees through the kernel MMU lock. Nothing under it allocates, so §9
/// (locking)'s no-allocation-in-interrupt rule holds. See nifeos/record:notes/ipc-tables-lock-inventory.md.
///
/// A queue lock (`sync::InterruptSafeQueueLock`): every core's `schedule` takes it with interrupts
/// masked, and a test-and-set lock let a core that released and retook it in a loop keep another
/// core's `schedule` waiting for up to 170 ms. A waiter waits for at most the cores that asked
/// before it (`inter_process_communication_tables_wait_tests` in the system tests), spinning for a
/// bound and then parking until the core ahead of it releases (`sync::KernelParking`).
pub(super) static IPC_TABLES: crate::sync::InterruptSafeQueueLock<Option<IpcTables>> =
    crate::sync::InterruptSafeQueueLock::new_queued(rank::IPC_TABLES, None);

/// [`IPC_TABLES`], held.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/ipc-tables-ticket-lock.
pub(super) type InterProcessCommunicationTablesGuard<'a> =
    crate::sync::InterruptSafeQueueGuard<'a, Option<IpcTables>>;

/// **Take [`IPC_TABLES`], run `f` holding it, and return how many counter ticks the lock took to get
/// and what `queued` and `f` returned.** A system-test seam: the wait test
/// (`inter_process_communication_tables_wait_tests`) contends the lock from every core through it.
///
/// `queued` runs once this core holds its place in line (after it joins the queue lock's line),
/// and the wait counts from there, so it is the lock's alone: neither an interrupt handler nor the
/// host descheduling this core before it joined the line adds to it. Interrupts are masked for the
/// whole call. `queued` and `f` run with interrupts masked, and `f` with the lock held, so neither
/// may take a lock of rank `IPC_TABLES` or above.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/ipc-tables-ticket-lock.
#[cfg(feature = "system_tests")]
pub fn with_inter_process_communication_tables_held<Q, R>(
    queued: impl FnOnce() -> Q,
    f: impl FnOnce() -> R,
) -> (u64, Q, R) {
    let mut joined = None;
    let guard = IPC_TABLES.lock_queued(|| joined = Some((crate::arch::timer::now(), queued())));
    let (start, queued) = joined.expect("lock_queued calls queued before it returns");
    let waited = crate::arch::timer::now().saturating_sub(start);
    let result = f();
    drop(guard);
    (waited, queued, result)
}

/// The scheduler before anything is in it, as an installed scheduler, in `.rodata`. [`initialize`]
/// copies its bytes into [`IPC_TABLES`] with `ptr::copy_nonoverlapping`, so an unoptimised build
/// builds no [`IpcTables`] temporary on the boot stack. Nothing else reads it. It is a `static`
/// and not a `const` because the aggregate is large enough that a `const` copy would be a stack
/// temporary wherever it was named.
///
/// Name: provisional, minted 2026-11-05 (UTC) by sched-boot-stack-and-asid-comments.
pub(super) static EMPTY_INSTALLED_TABLES: IpcTablesImage = IpcTablesImage(Some(IpcTables {
    threads: Threads::new(),
    rendezvous_table: generational_table::Table::new(),
    kernel_ep_region: None,
    kernel_ep_chunks: 0,
    notification_table: generational_table::Table::new(),
    timer_table: generational_table::Table::new(),
    address_waits: AddressWaitTable::new(),
    processes: generational_table::Table::new(),
}));

/// A `Sync` holder for [`EMPTY_INSTALLED_TABLES`]: the tables are only copied from, as bytes.
pub(super) struct IpcTablesImage(pub(super) Option<IpcTables>);

// SAFETY: the value is const-built and immutable, and the only use is a bytewise copy.
unsafe impl Sync for IpcTablesImage {}
