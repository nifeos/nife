//! The kernel's lock: a spinlock that masks interrupts while held and enforces a lock order.
//!
//! Mask interrupts first, then take the lock; release the lock first, then restore interrupts.
//! Either other order leaves a window where this core holds the lock with interrupts live, and a
//! handler that wants the same lock spins forever. The guard restores the interrupt state it found
//! rather than enabling, so a lock released inside a handler does not unmask it. See
//! nifeos/record:notes/locking.md and DECISIONS §9 (locking).
//!
//! # BUGS
//!
//! - Some guarded fields carry no lock letter yet (§267 (a comment states the constraint as it is
//!   now), rule 4): a payload that is a tuple, an `Option` or `()`, a struct from another crate
//!   (`REGIONS`' `RegionTable`, `ASIDS`), and every lock outside the kernel. Each crate letters its
//!   own structs in its own repository.
//! - Every lock but `IPC_TABLES` is not fair (`test_and_set_lock`): a waiter, interrupts masked,
//!   can lose every round to a core that retakes it. `IPC_TABLES` is an [`InterruptSafeQueueLock`],
//!   served in arrival order; a waiter whose virtual CPU is descheduled still holds up those behind
//!   it (`queue_lock`'s BUGS), and one that parks gives its processor back meanwhile.
//! - [`KernelParking`]'s spin bound is Linux's, not measured here (`lock_wait` keeps no longest hold).
//! - `x86_64` parks only under KVM's `KVM_FEATURE_PV_UNHALT`, which no gate runs (`arch::lock_parking`).

use core::marker::PhantomData;
use core::mem::ManuallyDrop;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::Ordering;

use queue_lock::{Parking, QueueLock, QueueLockGuard};
use test_and_set_lock::SpinLock;

use crate::arch::interrupts;

/// Lock ranks: a lock may only be taken strictly below every rank this core already holds.
///
/// A cycle is then unrepresentable, so an AB-BA deadlock cannot be written (nifeos/record:notes/deadlock.md).
/// Two locks at the same rank never nest. Why each rank sits where it does, and which locks it is
/// taken under, is in nifeos/record:notes/locking.md, "The ranks, and why each sits where it does".
pub mod rank {
    /// The user-built address spaces, behind `Object::AddressSpace`. Top of the order. A `MAP_INTO`
    /// takes `MAPPINGS`, the caller's capability table and `MEMORY_REGION` under it, and an
    /// `UNMAP` takes `MAPPINGS`; neither takes `IPC_TABLES`. `IPC_TABLES` is taken under it to bind
    /// a space (`CONFIGURE`, and `RETYPE_OBJECT` of a process, through
    /// `user::bind_user_address_space`) and by the region sweep
    /// (`user::reap_address_spaces_in_region`).
    pub const ADDRESS_SPACES: u32 = 61;

    /// The thread table and the endpoints. Above the locks a kernel stack takes, because spawn
    /// builds a new thread's stack, and a region's reclaim drops a dead thread's, while holding
    /// it. The reaper releases it before it drops a stack (`sched::process::reap_corpse`).
    pub const IPC_TABLES: u32 = 60;

    /// A core's migration inbox, locked by another core to hand it a thread. Below `IPC_TABLES`,
    /// under which placement runs. A core locks at most one inbox at a time.
    pub const INBOX: u32 = 59;

    /// The memory regions. Below `MAPPINGS`, which retypes a log page from the payer's region, and
    /// below `IPC_TABLES`.
    pub const MEMORY_REGION: u32 = 58;

    /// One thread's capability table, one lock per thread in its TCB page (provisional name).
    ///
    /// The running thread's own lookups take it alone; another thread's table is taken only under
    /// `IPC_TABLES`; a holder takes nothing. See nifeos/record:notes/locking.md for why that order is the speed.
    pub const CAPABILITY_TABLE: u32 = 57;

    /// The kernel's own object budget, which kernel stacks and TCB pages draw from. Above
    /// `MEMORY_REGION`, which it takes once, while held, to create its region (each page is
    /// retyped after release); below `IPC_TABLES`, under which spawn claims pages and the thread
    /// table's removal recycles them.
    pub const KMEM: u32 = 59;

    /// The virtio transport table, taken from a system call with no other lock held, and from the thread
    /// table's removal (under `IPC_TABLES`) to release a dead driver's device.
    pub(crate) const VIRTUAL_IO: u32 = 56;

    /// The IOMMU driver's device: the SMMUv3's or RISC-V IOMMU's tables and queues. Above the frame
    /// allocator, which a driver takes under it for a new leaf of its device table; the DMA
    /// domain's page-table frames are allocated before it is taken (`crate::iommu::confine`).
    pub const IOMMU: u32 = 54;

    /// The MSI vectors handed out on `x86_64` and on riscv64 under the AIA, held while a vector is
    /// looked up or handed out (`arch::interrupt_controller::alloc_msi_vector`). Below `E1000E_ROUTE` and
    /// `VIRTUAL_IO`, and above `IOMMU`, which a new vector takes on `x86_64` for its remapping entry. It
    /// shares `STACK_VA`'s rank, and the two never nest.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by lane/msi-vectors-freed-at-driver-exit.
    #[cfg_attr(target_arch = "aarch64", allow(dead_code))]
    pub const MSI_GRANTS: u32 = 55;

    /// The free list of thread-stack virtual addresses. Below `IPC_TABLES`, because spawn builds a
    /// `KernelStack` and a region's reclaim drops one while holding it.
    pub const STACK_VA: u32 = 55;

    /// The `e1000e`'s interrupt route, held while its one vector is allocated and programmed
    /// (`pci::route_e1000e`). Above `IOMMU`, which the allocation takes for a remapping entry.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1181-e1000e-receives-by-interrupt.
    pub const E1000E_ROUTE: u32 = 56;

    /// The revocation registry (§13 (capability revocation)): which address spaces live, and where
    /// their mapping logs are. Above `MEMORY_REGION`. Below `IPC_TABLES`, under which one path
    /// takes it: an address wait's compare (`sched::address_wait`) walks to the user word and
    /// loads it under both, taking only the frame allocator beneath. Nothing holding it takes
    /// `IPC_TABLES`, and the reaper drops address spaces outside `IPC_TABLES` (`finish_switch`).
    pub const MAPPINGS: u32 = 59;

    /// The kernel's own page tables (`mmu::map_page` / `unmap_page`), shared by every core. Below
    /// `IPC_TABLES`, because spawn maps a thread's kernel stack, and a region's reclaim unmaps a
    /// dead one, while holding it; above the allocators, because a new mapping takes table frames.
    /// `STACK_VA` is released before a stack is mapped and taken after it is unmapped, so the two
    /// never nest.
    pub(crate) const KERNEL_MMU: u32 = 45;

    pub(crate) const PAGE_FRAMES: u32 = 30;
    pub const RAM: u32 = 30;

    /// The ASID allocator, taken alone at address-space creation and teardown.
    pub(crate) const ASIDS: u32 = 15;

    /// The interrupt controller: the GIC on aarch64, the PLIC on RISC-V. Taken by the interrupt
    /// handler,
    /// which may print while holding it. One rank for two drivers that never coexist; `x86_64`
    /// never takes it. A GICv3's ITS (`drivers::interrupt_translation_service`) takes it too, from
    /// the interrupt handler as well, never while the GIC's own lock is held nor the reverse, and
    /// allocates no frame under it. See
    /// nifeos/record:notes/locking.md.
    ///
    /// Name: ratified 2026-10-27 (#2797).
    #[cfg_attr(target_arch = "x86_64", allow(dead_code))] // the GIC and PLIC drivers are its only takers
    #[doc(alias = "irq")]
    pub const INTERRUPT_CONTROLLER: u32 = 20;

    /// The ISA record, written once at boot. A leaf above the console; the boot print copies it out
    /// and releases before printing.
    pub(crate) const ISA: u32 = 12;

    /// The `x86_64` ACPI walk, written once by `memory::initialize`. A leaf above the console.
    #[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))] // ACPI is x86_64's description
    pub(crate) const ACPI: u32 = 13;

    /// Why the last region reclaim refused, test builds only. A leaf written under `IPC_TABLES`.
    /// Name: provisional.
    #[cfg_attr(not(feature = "system_tests"), allow(dead_code))]
    pub(crate) const RECLAIM_REFUSAL: u32 = 11;

    pub const CONSOLE: u32 = 10;

    /// Holding nothing.
    pub(crate) const NONE: u32 = u32::MAX;
}

/// Return the lowest lock rank this core holds, `rank::NONE` for none. Test support.
///
/// The rank lives in this core's `PerCpu` block, touched only by its own core with interrupts
/// masked.
#[cfg_attr(not(test), allow(dead_code))] // the ranking tests; also a debugger's friend
pub(crate) fn current_rank() -> u32 {
    crate::cpu::current().held_rank.load(Ordering::Relaxed)
}

/// Would taking a lock of `rank` violate the order? Test support: the violation itself is an
/// `assert!`, and a kernel test cannot survive one.
#[cfg_attr(not(test), allow(dead_code))] // the ranking tests are the only callers
pub(crate) fn would_violate(rank: u32) -> bool {
    rank >= current_rank()
}

/// Forget every rank this core holds.
///
/// # Safety
///
/// **Panic and fault paths only**, alongside `console::force_unlock`. A panic while holding the
/// console (rank 10) would otherwise fail the ranking on the panic handler's own print and lose
/// the message to a recursive panic. Resets only the calling core's block.
pub(crate) unsafe fn force_reset_ranks() {
    crate::cpu::current()
        .held_rank
        .store(rank::NONE, Ordering::Relaxed);
}

/// Panic for a lock taken out of order. Out of line and cold, so no `lock()` site carries the
/// formatted message (nifeos/record:notes/locking.md, "Why the lock path carries inline hints").
///
/// Name: provisional, like every new function in this tree until an architect rules.
#[cold]
#[inline(never)]
fn lock_order_violation(rank: u32, held: u32) -> ! {
    panic!(
        "LOCK ORDER VIOLATION: taking a rank-{} lock while holding rank {}. \
         Locks must be acquired in strictly decreasing rank. See kernel/src/sync.rs.",
        rank, held,
    );
}

/// **The spinlock under an [`InterruptSafeMutualExclusionLock`]**: the exclusion alone, with no
/// interrupt masking and no rank. Two implement it. A [`SpinLock`] (test-and-set) is the default and
/// lets whichever waiter reaches it first win; a [`QueueLock`] serves waiters in the order they
/// asked and lets a waiter park, for a lock that many cores take in a loop (`IPC_TABLES`, see
/// [`InterruptSafeQueueLock`]).
///
/// Every method is `unsafe` with one contract: interrupts are masked on this core from the call
/// until the guard drops, and this core holds no other guard of the same lock. A queue lock names
/// its taker by the core's id, which is then the taker's alone ([`InterruptSafeMutualExclusionLock`]
/// masks first and its rank check refuses a second take).
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/ipc-tables-ticket-lock.
pub trait RawSpinLock<T> {
    /// The held lock; its drop releases it.
    type Guard<'a>: DerefMut<Target = T>
    where
        Self: 'a;

    /// Spin, or park, until held.
    ///
    /// # Safety
    ///
    /// The trait's contract.
    #[cfg_attr(feature = "lock_wait", allow(dead_code))] // `lock_wait` takes through `lock_noting_wait`
    unsafe fn lock(&self) -> Self::Guard<'_>;

    /// [`lock`](Self::lock), calling `waiting` once, before the wait, if the lock is held when this
    /// taker first looks. `lock_wait`'s timing starts its clock there.
    ///
    /// # Safety
    ///
    /// The trait's contract.
    ///
    /// Name: provisional, `queue_lock`'s.
    #[cfg_attr(not(feature = "lock_wait"), allow(dead_code))] // `lock_wait`'s timing is the one caller
    unsafe fn lock_noting_wait(&self, waiting: impl FnOnce()) -> Self::Guard<'_>;

    /// Spin until held, calling `queued` once this taker holds its place in line: after a
    /// [`QueueLock`] taker joins, and before a [`SpinLock`]'s first attempt, since a test-and-set
    /// lock keeps no line. For a test that counts the takers who entered ahead of it.
    ///
    /// # Safety
    ///
    /// The trait's contract.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/ipc-tables-ticket-lock.
    #[cfg(feature = "system_tests")]
    unsafe fn lock_queued(&self, queued: impl FnOnce()) -> Self::Guard<'_>;

    /// Release the lock `guard` holds, by dropping it. A lock whose release is too long to copy
    /// into every caller overrides this with one out-of-line copy.
    ///
    /// # Safety
    ///
    /// As for [`ManuallyDrop::drop`]: `guard` is dropped here and never used again.
    ///
    /// Name: provisional.
    #[inline(always)]
    unsafe fn unlock<'a>(guard: &mut ManuallyDrop<Self::Guard<'a>>)
    where
        Self: 'a,
    {
        // SAFETY: forwarded from this function's contract.
        unsafe { ManuallyDrop::drop(guard) }
    }
}

/// **A spinlock that the panic path can break open.** A test-and-set lock can; a queue lock
/// cannot, since its waiters hold nodes in a line no store can rebuild.
///
/// Name: provisional.
pub trait ForceUnlock {
    /// Release the lock, whoever holds it.
    ///
    /// # Safety
    ///
    /// The panic and fault paths only, as for `test_and_set_lock`'s own `force_unlock`.
    unsafe fn force_unlock(&self);
}

impl<T> RawSpinLock<T> for SpinLock<T> {
    type Guard<'a>
        = test_and_set_lock::SpinLockGuard<'a, T>
    where
        T: 'a;

    #[inline(always)]
    unsafe fn lock(&self) -> Self::Guard<'_> {
        SpinLock::lock(self)
    }

    #[inline(always)]
    unsafe fn lock_noting_wait(&self, waiting: impl FnOnce()) -> Self::Guard<'_> {
        // `try_lock` is the compare-and-swap `lock` opens with, so an uncontended take pays for
        // nothing more.
        match SpinLock::try_lock(self) {
            Some(guard) => guard,
            None => {
                waiting();
                SpinLock::lock(self)
            }
        }
    }

    #[cfg(feature = "system_tests")]
    unsafe fn lock_queued(&self, queued: impl FnOnce()) -> Self::Guard<'_> {
        queued();
        SpinLock::lock(self)
    }
}

impl<T> ForceUnlock for SpinLock<T> {
    unsafe fn force_unlock(&self) {
        // SAFETY: the trait method's contract is the crate method's, forwarded unweakened.
        unsafe { SpinLock::force_unlock(self) }
    }
}

/// The queue lock under an [`InterruptSafeQueueLock`]: one slot per core, which parks the
/// kernel's way.
type KernelQueueLock<T> = QueueLock<T, KernelParking, { crate::cpu::MAXIMUM_CPUS }>;

impl<T> RawSpinLock<T> for KernelQueueLock<T> {
    type Guard<'a>
        = QueueLockGuard<'a, T, KernelParking, { crate::cpu::MAXIMUM_CPUS }>
    where
        T: 'a;

    /// **One out-of-line copy, in `.text.hot`.** The uncontended take is one compare-and-swap,
    /// with the line and the wait out of line in `queue_lock`; copied into each of the dozen sites
    /// that take `IPC_TABLES` on the IPC paths it put about 1.2 KB on the fastpath footprint, and
    /// one call costs a branch and a return.
    #[inline(never)]
    #[cfg_attr(
        target_os = "none",
        unsafe(link_section = ".text.hot.sync.queue_lock_take")
    )]
    unsafe fn lock(&self) -> Self::Guard<'_> {
        // SAFETY: the core's id is below `MAXIMUM_CPUS`, and by the trait's contract no other
        // taker uses it until this guard drops: interrupts are masked, so nothing else on this
        // core runs, and this core holds no other guard of this lock.
        unsafe { QueueLock::lock(self, crate::cpu::id()) }
    }

    #[inline(always)]
    unsafe fn lock_noting_wait(&self, waiting: impl FnOnce()) -> Self::Guard<'_> {
        // SAFETY: as in `lock`.
        unsafe { QueueLock::lock_noting_wait(self, crate::cpu::id(), waiting) }
    }

    #[cfg(feature = "system_tests")]
    unsafe fn lock_queued(&self, queued: impl FnOnce()) -> Self::Guard<'_> {
        // SAFETY: as in `lock`.
        unsafe { QueueLock::lock_queued(self, crate::cpu::id(), queued) }
    }

    /// **One out-of-line copy, in `.text.hot`**, for the reason [`lock`](Self::lock) is one: the
    /// release, a compare-and-swap with the hand-over to the line out of line, copied into each
    /// site that drops an `IPC_TABLES` guard, would put its call and its branch at every one.
    #[inline(never)]
    #[cfg_attr(
        target_os = "none",
        unsafe(link_section = ".text.hot.sync.queue_lock_release")
    )]
    unsafe fn unlock<'a>(guard: &mut ManuallyDrop<Self::Guard<'a>>)
    where
        Self: 'a,
    {
        // SAFETY: forwarded from this function's contract.
        unsafe { ManuallyDrop::drop(guard) }
    }
}

/// **How a kernel waiter for a queue lock parks**: it spins for [`spin_limit`](Parking::spin_limit)
/// steps, then waits for an interrupt with interrupts still masked, and its predecessor's release
/// wakes it with the reschedule interrupt (aarch64 and riscv64) or KVM's kick (`x86_64`). Where the
/// wake could not reach it, it keeps spinning. Each architecture's `lock_parking` gives the three
/// halves and the manual sections they rest on.
///
/// Name: provisional. Considered `InterruptParking`, which says how and not for whom.
pub struct KernelParking;

/// The spin steps a waiter takes before it may park: `SPIN_THRESHOLD`, `1 << 15`, the figure
/// Linux's paravirtual queued spinlock spins before it halts (`arch/x86/include/asm/spinlock.h`).
/// Provisional until a measurement of the longest hold of `IPC_TABLES` replaces it.
const SPIN_STEPS_BEFORE_PARKING: u32 = 1 << 15;

impl Parking for KernelParking {
    #[inline(always)]
    fn spin_limit(&self) -> u32 {
        SPIN_STEPS_BEFORE_PARKING
    }

    fn can_park(&self) -> bool {
        crate::arch::lock_parking::can_park()
    }

    fn park(&self) {
        crate::arch::lock_parking::park();
    }

    fn wake(&self, slot: usize) {
        crate::arch::lock_parking::wake(slot);
    }
}

/// A mutual exclusion lock (the common word is mutex) that is a spinlock masking interrupts while it
/// is held, and enforces a global lock order.
///
/// Every lock in the kernel should be one of these. Keep the critical section short: interrupts are
/// off for the whole of it (DECISIONS §9). `L` is the spinlock underneath: a test-and-set
/// [`SpinLock`] unless the lock is an [`InterruptSafeQueueLock`].
///
/// Name: provisional. `Mutex` spelled out as `MutualExclusionLock`; the earlier `InterruptSafe`
/// qualifier was ratified 2026-10-27 (#2797).
#[doc(alias = "irq")]
#[doc(alias = "mutex")]
pub struct InterruptSafeMutualExclusionLock<T, L = SpinLock<T>> {
    inner: L,
    rank: u32,
    _data: PhantomData<fn() -> T>,
}

/// **An [`InterruptSafeMutualExclusionLock`] whose waiters are served in the order they asked, and
/// park**: a [`QueueLock`] underneath, made with [`InterruptSafeMutualExclusionLock::new_queued`].
///
/// For a lock that every core takes in a loop with interrupts masked, where a test-and-set lock let
/// one core wait 170 ms while another released and retook it (`IPC_TABLES`). It is an MCS queue lock
/// with the lock word of Linux's queued spinlock, less its pending bit: a take that finds the lock
/// free and nobody in line is one compare-and-swap, and any other joins the line, which a later
/// taker can never pass. A waiter spins for a bound and then parks, so a guest's waiting virtual
/// CPUs leave their processors to the hypervisor rather than spin on them ([`KernelParking`]).
///
/// Name: provisional.
pub type InterruptSafeQueueLock<T> = InterruptSafeMutualExclusionLock<T, KernelQueueLock<T>>;

/// The guard of an [`InterruptSafeQueueLock`].
///
/// Name: provisional.
pub type InterruptSafeQueueGuard<'a, T> = InterruptSafeGuard<'a, T, KernelQueueLock<T>>;

impl<T> InterruptSafeMutualExclusionLock<T> {
    /// Make a lock of `rank`, from [`rank`], holding `value`.
    pub const fn new(rank: u32, value: T) -> Self {
        Self {
            inner: SpinLock::new(value),
            rank,
            _data: PhantomData,
        }
    }
}

impl<T> InterruptSafeQueueLock<T> {
    /// Make a queue lock of `rank`, from [`rank`], holding `value`. Named apart from
    /// [`new`](InterruptSafeMutualExclusionLock::new) so a bare `InterruptSafeMutualExclusionLock::new`
    /// still names one constructor.
    ///
    /// Name: provisional.
    pub const fn new_queued(rank: u32, value: T) -> Self {
        Self {
            inner: QueueLock::new(value, KernelParking),
            rank,
            _data: PhantomData,
        }
    }
}

impl<T, L: RawSpinLock<T>> InterruptSafeMutualExclusionLock<T, L> {
    /// Mask interrupts, then take the lock, and return the guard that undoes both.
    ///
    /// Panics if this core holds a lock of `self`'s rank or lower. `#[inline]` so each codegen unit
    /// decides for itself, the same on every host (nifeos/record:notes/locking.md).
    ///
    /// Runs in any context, interrupt handlers included.
    #[inline]
    pub fn lock(&self) -> InterruptSafeGuard<'_, T, L> {
        // ORDER: mask first, THEN acquire. Reversing these reintroduces the deadlock.
        let interrupts_were_enabled = interrupts::disable();
        self.lock_masked(interrupts_were_enabled)
    }

    /// [`lock`](Self::lock) after the caller has masked interrupts, with the state it found, which
    /// the guard restores. Private: [`lock_found`] is the one other caller. Always inlined, so
    /// `lock` is one call in the gate's -O0 build.
    #[inline(always)]
    fn lock_masked(&self, interrupts_were_enabled: bool) -> InterruptSafeGuard<'_, T, L> {
        let held = self.enter_rank();

        // Only a contended acquisition pays for the timing: `waiting` runs only then.
        #[cfg(feature = "lock_wait")]
        let guard = {
            let mut started = None;
            // SAFETY: interrupts are masked (this function's caller), and the rank check above
            // refuses a second take of this lock on this core.
            let guard = unsafe {
                self.inner
                    .lock_noting_wait(|| started = Some(crate::arch::timer::now()))
            };
            if let Some(t0) = started {
                crate::lock_wait::contended(self.rank, crate::arch::timer::now() - t0);
            }
            guard
        };
        // The tick sampler counts the same contended wait, timed the same way.
        #[cfg(all(feature = "tick_sampler", not(feature = "lock_wait")))]
        let guard = {
            let mut started = None;
            // SAFETY: as above.
            let guard = unsafe {
                self.inner
                    .lock_noting_wait(|| started = Some(crate::arch::timer::now()))
            };
            if let Some(t0) = started {
                crate::testing::tick_sampler::contended(crate::arch::timer::now() - t0);
            }
            guard
        };
        // SAFETY: as above.
        #[cfg(not(any(feature = "lock_wait", feature = "tick_sampler")))]
        let guard = unsafe { self.inner.lock() };

        InterruptSafeGuard {
            guard: ManuallyDrop::new(guard),
            interrupts_were_enabled,
            previous_rank: held,
        }
    }

    /// Check this lock's rank against the one this core holds, take it as the held rank, and
    /// return the one it replaces for the guard to restore. Interrupts must be masked; panics on a
    /// lock-order violation.
    #[inline(always)]
    fn enter_rank(&self) -> u32 {
        // Interrupts are off until the guard's `drop`, so nothing else touches this held-rank.
        let held_rank = &crate::cpu::current().held_rank;
        let held = held_rank.load(Ordering::Relaxed);

        // The check stays inline and its failure does not: see `lock_order_violation`.
        if self.rank >= held {
            lock_order_violation(self.rank, held);
        }

        held_rank.store(self.rank, Ordering::Relaxed);
        held
    }

    /// [`lock`](Self::lock), calling `queued` with interrupts masked once this core holds its
    /// place in line ([`RawSpinLock::lock_queued`]). For a system test that counts the takers who
    /// entered ahead of it; it skips `lock_wait`'s timing.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/ipc-tables-ticket-lock.
    #[cfg(feature = "system_tests")]
    pub(crate) fn lock_queued(&self, queued: impl FnOnce()) -> InterruptSafeGuard<'_, T, L> {
        let interrupts_were_enabled = interrupts::disable();
        let previous_rank = self.enter_rank();
        // SAFETY: interrupts are masked above, and the rank check refuses a second take of this
        // lock on this core.
        let guard = unsafe { self.inner.lock_queued(queued) };
        InterruptSafeGuard {
            guard: ManuallyDrop::new(guard),
            interrupts_were_enabled,
            previous_rank,
        }
    }
}

impl<T, L: RawSpinLock<T> + ForceUnlock> InterruptSafeMutualExclusionLock<T, L> {
    /// Break the lock open, whoever holds it, so a panic can still print (Linux's
    /// `bust_spinlocks`).
    ///
    /// # Safety
    ///
    /// **For the panic and fault paths only, and nothing else, ever.** Whatever the previous holder
    /// was doing is now half-finished and its data may be inconsistent.
    pub(crate) unsafe fn force_unlock(&self) {
        // SAFETY: this function's own `# Safety` contract is exactly the one this call needs; it forwards, it does not weaken.
        unsafe { self.inner.force_unlock() }
    }
}

/// Mask interrupts, find a lock with `find`, and take it, masking once (provisional name).
///
/// For a lock whose identity is per-core state: with interrupts masked, the thread cannot migrate
/// between reading this core's block and taking the lock it names. Returns `None`, with the state
/// restored, when `find` does. The guard restores the state found before `find` ran.
#[inline]
pub(crate) fn lock_found<'a, T: 'a, L: RawSpinLock<T> + 'a>(
    find: impl FnOnce() -> Option<&'a InterruptSafeMutualExclusionLock<T, L>>,
) -> Option<InterruptSafeGuard<'a, T, L>> {
    let interrupts_were_enabled = interrupts::disable();
    if let Some(lock) = find() {
        Some(lock.lock_masked(interrupts_were_enabled))
    } else {
        interrupts::restore(interrupts_were_enabled);
        None
    }
}

/// Name: ratified 2026-10-27 (#2797).
#[doc(alias = "irq")]
pub struct InterruptSafeGuard<'a, T, L: RawSpinLock<T> + 'a = SpinLock<T>> {
    guard: ManuallyDrop<L::Guard<'a>>,
    interrupts_were_enabled: bool,
    previous_rank: u32,
}

impl<'a, T, L: RawSpinLock<T> + 'a> Drop for InterruptSafeGuard<'a, T, L> {
    /// Release the lock, restore the rank found, then restore interrupts.
    ///
    /// `#[inline(always)]` so it lands in `.text.hot` with its caller on every build
    /// (nifeos/record:notes/locking.md, "Why the lock path carries inline hints").
    #[inline(always)]
    fn drop(&mut self) {
        // ORDER: release the lock, THEN restore interrupts. Reversing these leaves a window
        // where an interrupt can fire while we still hold the lock. Same deadlock.
        //
        // SAFETY: we drop the guard exactly once, here, and never touch it again.
        unsafe { L::unlock(&mut self.guard) };

        // The rank we found, not `NONE`: an inner lock's release must not report that we hold
        // nothing. Interrupts are still masked, so this core still owns its block.
        crate::cpu::current()
            .held_rank
            .store(self.previous_rank, Ordering::Relaxed);

        // RESTORE, not enable. See the module docs.
        interrupts::restore(self.interrupts_were_enabled);
    }
}

impl<'a, T, L: RawSpinLock<T> + 'a> Deref for InterruptSafeGuard<'a, T, L> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.guard
    }
}

impl<'a, T, L: RawSpinLock<T> + 'a> DerefMut for InterruptSafeGuard<'a, T, L> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.guard
    }
}

#[cfg(test)]
mod tests {
    //! Tests for the kernel's lock.

    /// The lock masks interrupts for as long as it is held (nifeos/record:notes/locking.md).
    #[test_case]
    fn interrupt_safe_mutual_exclusion_lock_masks_interrupts_while_held() {
        use crate::arch::interrupts;
        use crate::sync::{InterruptSafeMutualExclusionLock, rank};

        static M: InterruptSafeMutualExclusionLock<u32> =
            InterruptSafeMutualExclusionLock::new(rank::PAGE_FRAMES, 7);

        interrupts::enable();
        assert!(
            interrupts::is_enabled(),
            "test setup: interrupts should be on"
        );

        {
            let guard = M.lock();
            assert_eq!(*guard, 7);
            assert!(
                !interrupts::is_enabled(),
                "interrupts are still live while the lock is held: this is the deadlock"
            );
        }

        assert!(
            interrupts::is_enabled(),
            "interrupts were not restored after the guard dropped"
        );
    }

    /// The guard restores the interrupt state it found rather than enabling.
    ///
    /// A lock released where interrupts were already masked, in a handler or under an outer lock,
    /// must leave them masked.
    #[test_case]
    fn interrupt_safe_mutual_exclusion_lock_restores_rather_than_enables() {
        use crate::arch::interrupts;
        use crate::sync::{InterruptSafeMutualExclusionLock, rank};

        static M: InterruptSafeMutualExclusionLock<u32> =
            InterruptSafeMutualExclusionLock::new(rank::PAGE_FRAMES, 0);

        // Pretend we are inside an interrupt handler: interrupts already masked.
        let outer = interrupts::disable();
        assert!(!interrupts::is_enabled());

        {
            let _guard = M.lock();
            assert!(!interrupts::is_enabled());
        }

        assert!(
            !interrupts::is_enabled(),
            "dropping the guard ENABLED interrupts inside an interrupt-disabled context"
        );

        interrupts::restore(outer);
    }

    /// Nesting must not corrupt the state either.
    #[test_case]
    fn nested_locks_restore_correctly() {
        use crate::arch::interrupts;
        use crate::sync::{InterruptSafeMutualExclusionLock, rank};

        // A is taken first, so A must outrank B.
        static A: InterruptSafeMutualExclusionLock<u32> =
            InterruptSafeMutualExclusionLock::new(rank::STACK_VA, 1);
        static B: InterruptSafeMutualExclusionLock<u32> =
            InterruptSafeMutualExclusionLock::new(rank::PAGE_FRAMES, 2);

        interrupts::enable();

        {
            let a = A.lock();
            assert!(!interrupts::is_enabled());
            {
                let b = B.lock();
                assert!(!interrupts::is_enabled());
                assert_eq!(*a + *b, 3);
            }
            assert!(
                !interrupts::is_enabled(),
                "the inner guard re-enabled interrupts while the outer lock is still held"
            );
        }

        assert!(
            interrupts::is_enabled(),
            "the outer guard failed to restore"
        );
    }

    // --- lock ranking (DECISIONS §9) ---

    /// Holding nothing means anything may be taken.
    #[test_case]
    fn holding_nothing_permits_any_rank() {
        use crate::sync::{current_rank, rank, would_violate};

        assert_eq!(current_rank(), rank::NONE, "a previous test leaked a lock");
        assert!(!would_violate(rank::KERNEL_MMU));
        assert!(!would_violate(rank::CONSOLE));
    }

    /// The rank tracker follows the locks.
    #[test_case]
    fn taking_a_lock_records_its_rank() {
        use crate::sync::{InterruptSafeMutualExclusionLock, current_rank, rank};

        static M: InterruptSafeMutualExclusionLock<u32> =
            InterruptSafeMutualExclusionLock::new(rank::PAGE_FRAMES, 0);

        assert_eq!(current_rank(), rank::NONE);
        {
            let _g = M.lock();
            assert_eq!(current_rank(), rank::PAGE_FRAMES);
        }
        assert_eq!(
            current_rank(),
            rank::NONE,
            "the guard did not restore the rank"
        );
    }

    /// While holding a lock, only a strictly lower rank may be taken (nifeos/record:notes/deadlock.md).
    #[test_case]
    fn the_hierarchy_permits_only_strictly_decreasing_ranks() {
        use crate::sync::{InterruptSafeMutualExclusionLock, rank, would_violate};

        static FRAMES: InterruptSafeMutualExclusionLock<u32> =
            InterruptSafeMutualExclusionLock::new(rank::PAGE_FRAMES, 0);

        let _g = FRAMES.lock();

        // Lower: the panic path printing while holding the allocator.
        assert!(
            !would_violate(rank::CONSOLE),
            "console must be takeable from anywhere"
        );

        assert!(
            would_violate(rank::KERNEL_MMU),
            "KERNEL_MMU (45) while holding PAGE_FRAMES (30) must be refused"
        );

        // Equal: also refused, because equal rank declares no order.
        assert!(
            would_violate(rank::RAM),
            "two locks of equal rank must never nest: we never said which comes first"
        );
    }

    /// Releasing an inner lock restores the outer rank, not `NONE`, or the next acquisition would
    /// be checked against the wrong ceiling.
    #[test_case]
    fn releasing_an_inner_lock_restores_the_outer_rank() {
        use crate::sync::{InterruptSafeMutualExclusionLock, current_rank, rank};

        static OUTER: InterruptSafeMutualExclusionLock<u32> =
            InterruptSafeMutualExclusionLock::new(rank::STACK_VA, 0);
        static INNER: InterruptSafeMutualExclusionLock<u32> =
            InterruptSafeMutualExclusionLock::new(rank::PAGE_FRAMES, 0);

        let _o = OUTER.lock();
        assert_eq!(current_rank(), rank::STACK_VA);
        {
            let _i = INNER.lock();
            assert_eq!(current_rank(), rank::PAGE_FRAMES);
        }
        assert_eq!(
            current_rank(),
            rank::STACK_VA,
            "dropping the inner guard reported that we hold nothing, while the outer lock is \
             still held"
        );
    }
}
