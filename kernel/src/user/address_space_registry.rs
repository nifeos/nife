//! **The address-space registry**: every space a capability or a thread can name, and what holds
//! it (§249 (a running address space stays nameable)). See nifeos/record:notes/user-address-spaces.md.
//!
//! Name: provisional (milestone 812's lane, 2026-10-10 UTC).

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};

use super::*;

/// **How many address spaces the registry can name at once: every one the machine can hold.**
///
/// [`crate::revoke::MAXIMUM_SPACES`], because every [`AddressSpace`] is in the revocation registry
/// from build to drop and holds one entry here, so live spaces alone never fill this table; the
/// `const` assert keeps the two together. A full table is still possible, so every insert answers a
/// refusal: [`user_address_space_create`] returns `None`, and [`register_bound_address_space`]
/// panics. Its size in `.bss` is
/// `registry_footprint`; see nifeos/record:notes/user-address-spaces.md.
const MAXIMUM_USER_SPACES: usize = crate::revoke::MAXIMUM_SPACES;
const _: () = assert!(MAXIMUM_USER_SPACES >= crate::revoke::MAXIMUM_SPACES);

// Locks that guard struct fields in this file:
//     U    `USER_SPACES`

/// **One registry entry: a space, and what holds it if anything does** (§249; name provisional).
///
/// One holder per space: a thread that is a process of its own, or a process whose members share
/// the space by joining it (`BIND`, milestone 812). A second holder is refused.
struct Registered {
    space: AddressSpace,   // [U]
    bound: Option<Holder>, // [U]
}

/// **What holds a space** (milestone 812; name provisional): a thread that is a process of its own,
/// or a process object whose members run in it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Holder {
    /// A thread configured with the space directly.
    Thread(crate::thread::ThreadId),
    /// A process created holding the space (`RETYPE_OBJECT` of `object_type::PROCESS`).
    Process(crate::sched::ProcessId),
}

/// **What a thread keeps of the space it is bound to** (§249; name provisional): the registry's
/// name for it, and the three values the context switch reads, copied once at bind time.
///
/// The switch holds `IPC_TABLES`, which ranks below the registry's lock, so it reads this copy
/// instead; all three values are fixed for the space's life. The copy is safe because a bound space
/// is dropped only once its thread can never be switched in again, the rule
/// [`reap_address_spaces_in_region`] and the reaper keep.
#[derive(Clone, Copy)]
pub struct BoundSpace {
    name: u64,
    root: PhysicalMemoryAddress,
    ttbr0: u64,
    current_cpu_page: Option<u64>,
}

impl BoundSpace {
    fn of(name: u64, space: &AddressSpace) -> Self {
        BoundSpace {
            name,
            root: space.root(),
            ttbr0: space.ttbr0(),
            current_cpu_page: space.current_cpu_page.map(|(_, kernel_va)| kernel_va),
        }
    }

    /// **This copy with a thread's own current-CPU page** (milestone 812): a member of a process
    /// takes the process's copy and replaces the page with the one its slot holds.
    pub(crate) fn with_current_cpu_page(self, kernel_va: u64) -> Self {
        BoundSpace {
            current_cpu_page: Some(kernel_va),
            ..self
        }
    }

    /// Whether this copy carries a current-CPU page, which `CONFIGURE`'s result reports.
    pub(crate) fn has_current_cpu_page(&self) -> bool {
        self.current_cpu_page.is_some()
    }

    /// The registry's name for the space, which is what a thread's reaper takes it out by.
    pub fn name(&self) -> u64 {
        self.name
    }

    /// The physical address of the space's root table.
    pub fn root(&self) -> PhysicalMemoryAddress {
        self.root
    }

    /// The composed `TTBR0_EL1` (or `satp`, or `CR3`) value the context switch installs.
    pub(crate) fn ttbr0(&self) -> u64 {
        self.ttbr0
    }

    /// `AddressSpace::publish_current_cpu`, from the copy: one branch and one relaxed store.
    #[inline]
    pub(crate) fn publish_current_cpu(&self, cpu: u64) {
        if let Some(kernel_va) = self.current_cpu_page {
            // SAFETY: the frame is the bound space's own, freed only by that space's `Drop`, and
            // the space is dropped only after its thread can never be switched in again (this
            // type's own doc). The caller is the one core switching this thread in, so it is the
            // only writer for as long as the store takes.
            unsafe { moho_abi::current_cpu::publish(kernel_va as *mut _, cpu) };
        }
    }
}

/// **The address-space registry**: the kernel-side records behind `Object::AddressSpace`
/// capabilities, named generationally, and since §249 the owner of every space a capability or a
/// thread can name.
///
/// Two removers, and a removal is take-once: the reaper, by the name in a thread's [`BoundSpace`],
/// and the region sweep ([`reap_address_spaces_in_region`]). `Table::remove` hands the space out
/// once and kills the name in the same step, so a double free is not representable. Deleting a
/// capability removes nothing (§249's amendment (a)).
static USER_SPACES: crate::sync::InterruptSafeMutualExclusionLock<
    generational_table::Table<Registered, MAXIMUM_USER_SPACES>,
> = crate::sync::InterruptSafeMutualExclusionLock::new(
    crate::sync::rank::ADDRESS_SPACES,
    generational_table::Table::new(),
);

/// The registry's typed name for an address space's name. A temporary adapter: an address space
/// is still named by a `u64` across the kernel, and this module is the one edge where that word
/// becomes the registry's `Key`. It goes when `Object::AddressSpace` carries the
/// `Key` itself.
#[inline(always)]
const fn space_entry(name: u64) -> generational_table::Key<Registered> {
    generational_table::Key::from_bits(name)
}

/// **The registry's static footprint in bytes**, for the boot that reports it (§249's
/// `MAXIMUM_USER_SPACES` raise; name provisional).
#[cfg(any(test, feature = "system_tests"))]
#[cfg_attr(not(feature = "system_tests"), allow(dead_code))]
pub const fn registry_footprint() -> usize {
    size_of::<generational_table::Table<Registered, MAXIMUM_USER_SPACES>>()
}

/// Create an address space **in and backed by** `region` (the `RETYPE_OBJECT(ADDRESS_SPACE)` engine): the
/// root page is retyped from it (pinning it, atomically with the carve), and the region becomes
/// the space's table-and-record budget, exactly as for an exec-built space. `OutOfMemory` on an
/// exhausted region, and `SystemTableFull` on a full registry or all 255 ASIDs live (reachable,
/// since `MAXIMUM_SPACES` is 1,056).
pub fn user_address_space_create(region: u64) -> Result<u64, moho_abi::Error> {
    let root = crate::memory_region::retype_object_page(
        region,
        crate::memory_region::ObjectKind::AddressSpace,
    )
    .ok_or(moho_abi::Error::OutOfMemory)?;
    mmu::share_kernel_half(root); // RISC-V single-satp: the process root carries the kernel high half

    // The tag first, because the registry records it (see `AddressSpace::new`).
    // Every refusal below gives back the count the retype took: the page stays spent, but no
    // space holds a tag or a registry slot.
    let release = || {
        crate::memory_region::release_object(
            region,
            crate::memory_region::ObjectKind::AddressSpace,
        );
    };
    let Some(asid) = ASIDS.lock().alloc() else {
        release();
        return Err(moho_abi::Error::SystemTableFull);
    };
    if !crate::revoke::register_space(root, region, asid) {
        ASIDS.lock().free(asid);
        release();
        // Registry full; the carved page is spent, the caller's own loss (B.4 rule).
        return Err(moho_abi::Error::SystemTableFull);
    }

    let space = AddressSpace {
        root: PageFrame::from_physical_address(root),
        asid,
        // Lent: the caller holds this region's `MemoryRegion` capability (`Backing`).
        backing: Backing::Lent(region),
        // Attached when a TCB binds the space (`bind_user_address_space`): most callers of this
        // system call never run a thread, and some are sized to the page.
        current_cpu_page: None,
        thread_pages: [PhysicalMemoryAddress::new(0); moho_abi::current_cpu::THREAD_PAGE_SLOTS],
        thread_pages_made: 0,
        thread_pages_in_use: 0,
        live: false,
        #[cfg(feature = "coverage")]
        instrumented: false,
    };

    // No timebase page either: the userspace loader (`process_builder::build_child_space`)
    // maps one from its parent's rate, and most callers build nothing like an ELF process.
    let name = USER_SPACES
        .lock()
        .insert_with_key(|_| Registered { space, bound: None })
        .ok()
        .map(generational_table::Key::to_bits);
    // On a refusal the closure is dropped uncalled, and `space`'s `Drop` forgets the root, frees
    // the ASID and gives the count back; the page stays spent on the caller's budget. Nothing is
    // left to undo here, and a second free could take the ASID from a space given it since.
    name.ok_or(moho_abi::Error::SystemTableFull)
}

/// Map `phys` into the user-built space `name` at `va`, one page under one hold. Tables and the
/// §13 record come from the space's own backing region; an unrecordable mapping is unmapped and
/// refused, exactly as at the `page_frame::MAP` system call, because a mapping revocation cannot see is
/// the §13 use-after-free.
///
/// `under` says which capability's authority this mapping was made with, which is what scopes a
/// later `PageFrame::REVOKE` to that capability's derivation family rather than to the physical
/// page (DECISIONS §132 (what `PageFrame::REVOKE` owes an overlapping run)). The `MAP_INTO` system call passes the invoked frame capability's object; the
/// kernel's own callers, which build a space directly out of a region, pass
/// `PageMapSource::NoCapability`.
// The kernel's own wiring calls this only in test builds; the system tests build spaces with it.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
pub fn user_address_space_map(
    name: u64,
    va: u64,
    phys: PhysicalMemoryAddress,
    flags: Flags,
    under: crate::revoke::PageMapSource,
) -> Result<(), MapError> {
    let mut spaces = USER_SPACES.lock();
    let space = &mut spaces
        .get_mut(space_entry(name))
        .ok_or(MapError::NotMapped)?
        .space;

    space.map_physical(VirtualCpuAddress::new(va), phys, flags, under)?;
    // The I-cache is not coherent with the D-cache on aarch64, so a code page a loader filled with
    // data writes is synced through its direct-map VA (caches are PIPT to the point of
    // unification), or the child fetches the frame's old contents.
    if flags.is_user_executable() {
        sync_icache(mmu::phys_to_virt(phys).get(), FRAME_BYTES as usize);
    }
    Ok(())
}

/// The root table of a space the registry names, bound or not.
///
/// For tests, so a walker can ask what a space really maps. `None` once the space is gone: its
/// thread was reaped or its region destroyed (§249). The root is only a number once the lock
/// drops: the space can die and its root page go to another space, so a caller that acts on the
/// root resolves it under [`with_user_address_space`] instead, as `moho_abi::address_space::LIST`
/// does.
#[cfg(any(test, feature = "system_tests"))]
pub fn user_address_space_root(name: u64) -> Option<PhysicalMemoryAddress> {
    USER_SPACES
        .lock()
        .get(space_entry(name))
        .map(|e| e.space.root())
}

/// **Run `f` with the space `name` under the registry lock**, `None` if the name does not resolve:
/// `AddressSpace::MAP_INTO`'s and `UNMAP`'s way in (name provisional).
///
/// Holds `ADDRESS_SPACES` (61) for the whole of `f`, above `MAPPINGS` (59), which is why
/// the caller cannot use [`user_address_space_map`]. The caller checks the `Option` itself, to keep
/// its own refusal order: a frame that is not there answers before a space that is not there.
/// A running space resolves here too, so `UNMAP` unmaps with the function every revoke uses,
/// whose TLB obligation reaches every core.
pub fn with_user_address_space<R>(name: u64, f: impl FnOnce(Option<&mut AddressSpace>) -> R) -> R {
    let mut spaces = USER_SPACES.lock();
    f(spaces.get_mut(space_entry(name)).map(|e| &mut e.space))
}

/// **Bind the space `name` to the embryo `tid`** (`ThreadControlBlock::CONFIGURE`'s engine since
/// §249; name provisional). The space stays in the registry under its name (§249's option A).
///
/// `bind` gets the copy the thread will keep and returns the holder to record: the embryo, or the
/// process `RETYPE_OBJECT` is creating. `NoSuchSlot` if the name does not resolve; `WrongState` if
/// the space already has a holder (§249's amendment (b)); `bind`'s own refusal leaves it unbound.
///
/// Holds `ADDRESS_SPACES` (61), and `bind` takes `IPC_TABLES` (60) under it, so the bind
/// is one critical section across both tables.
pub(crate) fn bind_user_address_space(
    name: u64,
    bind: impl FnOnce(BoundSpace) -> Result<Holder, moho_abi::Error>,
) -> Result<(), moho_abi::Error> {
    let mut spaces = USER_SPACES.lock();
    let entry = spaces
        .get_mut(space_entry(name))
        .ok_or(moho_abi::Error::NoSuchSlot)?;
    if entry.bound.is_some() {
        return Err(moho_abi::Error::WrongState);
    }
    entry.space.attach_current_cpu_page();
    entry.space.make_live(); // a refused bind leaves it live, which costs a step on later maps
    let holder = bind(BoundSpace::of(name, &entry.space))?;
    // A thread that is a process of its own reads slot 0, the space's own page; a process's first
    // member takes slot 0 when it joins (`take_thread_page`).
    if matches!(holder, Holder::Thread(_)) {
        entry.space.thread_pages_in_use |= 1;
    }
    entry.bound = Some(holder);
    Ok(())
}

/// **A current-CPU page for a thread joining the process that holds `name`** (milestone 812
/// (`std::thread::spawn` runs real threads in one address space), §269 (how threads share a
/// process) fork 6): the lowest free slot, its page made and mapped read-only if the slot has
/// never been used, and rebuilt (unscheduled, with today's allowance) if it has. Returns
/// `(slot, user address, kernel address)`. `None` when every slot is taken, which is the
/// per-process thread limit (`moho_abi::current_cpu::THREAD_PAGE_SLOTS`), or no frame or table can
/// be had.
pub(crate) fn take_thread_page(name: u64) -> Option<(u8, u64, u64)> {
    let mut spaces = USER_SPACES.lock();
    let space = &mut spaces.get_mut(space_entry(name))?.space;
    let k = (!space.thread_pages_in_use).trailing_zeros() as usize;
    let va = moho_abi::current_cpu::thread_page_virtual_address(k)?;
    let bytes = moho_abi::current_cpu::build_page_with(
        core::num::NonZeroU64::new(u64::from(crate::smp::online_harts_mask().count_ones())),
        core::num::NonZeroU64::new(crate::arch::timer::TICK_HERTZ),
    );
    let kernel_va = if k == 0 {
        space.attach_current_cpu_page();
        space.current_cpu_page?.1
    } else if space.thread_pages_made & (1 << k) != 0 {
        mmu::phys_to_virt(space.thread_pages[k]).get()
    } else {
        let frame = crate::memory::alloc_zeroed()?;
        let kernel_va = mmu::phys_to_virt(frame.physical_address()).get();
        if space
            .map_physical(
                va,
                frame.physical_address(),
                Flags::user_read_only_data(),
                crate::revoke::PageMapSource::NoCapability,
            )
            .is_err()
        {
            crate::memory::free(frame);
            return None;
        }
        space.thread_pages[k] = frame.physical_address();
        space.thread_pages_made |= 1 << k;
        kernel_va
    };
    // SAFETY: the slot's own frame, owned by this space and not read by any thread while the slot
    // is free; `PAGE_CONTENT_BYTES` is far under a frame.
    unsafe {
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), kernel_va as *mut u8, bytes.len());
    }
    space.thread_pages_in_use |= 1 << k;
    Some((k as u8, va.get(), kernel_va))
}

/// **Give a thread's current-CPU page slot back** when the thread is reaped (milestone 812). The
/// frame stays mapped, read-only and unread, for the next thread to take the slot. Nothing if the
/// space is gone.
pub(crate) fn give_back_thread_page(name: u64, slot: u8) {
    if let Some(entry) = USER_SPACES.lock().get_mut(space_entry(name)) {
        entry.space.thread_pages_in_use &= !(1u16 << slot);
    }
}

/// **Whether the space `name` carries an instrumented image**: false when the name does not
/// resolve, else the marker flag `map_segments_in_band` recorded. Provisional name.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5360-el0-program-coverage.
#[cfg(feature = "coverage")]
pub(crate) fn space_is_instrumented(name: u64) -> bool {
    USER_SPACES
        .lock()
        .get(space_entry(name))
        .is_some_and(|entry| entry.space.instrumented)
}

/// **A copy of the bound space `name`, for a dump thread to borrow**, or `None` when the name does
/// not resolve or the space has no holder. Provisional name.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5360-el0-program-coverage.
#[cfg(feature = "coverage")]
pub(crate) fn bound_space_copy(name: u64) -> Option<BoundSpace> {
    let spaces = USER_SPACES.lock();
    let entry = spaces.get(space_entry(name))?;
    entry
        .bound
        .is_some()
        .then(|| BoundSpace::of(name, &entry.space))
}

/// **Put a space the kernel built into the registry, already bound to `tid`** (`sched::adopt_address_space`'s
/// half, §249; name provisional), and return the copy the thread keeps.
///
/// Panics if the table refuses the entry. [`MAXIMUM_USER_SPACES`] covers every space the revocation
/// registry can hold, so live spaces alone never fill it, but a full table is not impossible. The
/// callers are kernel spawn paths, which could not act on an error, so it panics rather than return
/// one.
pub(crate) fn register_bound_address_space(
    mut space: AddressSpace,
    tid: crate::thread::ThreadId,
) -> BoundSpace {
    space.make_live();
    let mut spaces = USER_SPACES.lock();
    let mut copy = None;
    spaces
        .insert_with_key(|key| {
            copy = Some(BoundSpace::of(key.to_bits(), &space));
            Registered {
                space: {
                    let mut space = space;
                    space.thread_pages_in_use |= 1; // the adopting thread reads slot 0
                    space
                },
                bound: Some(Holder::Thread(tid)),
            }
        })
        .expect("the address-space registry refused a space the kernel built");
    copy.expect("insert_with names the entry before it stores it")
}

/// **Take a space out of the registry**: the reaper's half of the take-once removal (§249), and the
/// system tests' way of ending a space without a thread. `None` if the name does not resolve, which
/// for the reaper means the region sweep took it first. The space drops in the caller, outside this
/// registry's lock, because its `Drop` takes the revocation, region and ASID locks.
pub fn take_user_address_space(name: u64) -> Option<AddressSpace> {
    USER_SPACES
        .lock()
        .remove(space_entry(name))
        .map(|e| e.space)
}

/// **Tear down every space a region's destruction ends** (object revocation, the address-space
/// case). Each removed space drops here; its memory comes back at the enclosing `reclaim_region`.
///
/// It takes an unbound space rooted in `[base, end)`, a bound space whose holder is gone, and a
/// bound space rooted in the span whose thread is a corpse no core stands on
/// (`address_space_sweep::sweep_takes`). A bound space whose thread can still run is left alone
/// (milestone 765 (a destroyed region cannot free the root a running thread walks)). See
/// nifeos/record:notes/user-address-spaces.md.
///
/// Each victim is chosen and removed under one hold of the registry's lock, so a concurrent
/// [`bind_user_address_space`] either binds the space first, and the sweep then sees a holder that
/// can run, or finds the name dead. The scan resumes at the slot after each victim, so one sweep
/// examines each entry at most once.
///
/// Takes the registry lock and, under it, `IPC_TABLES` once per victim (61 then 60). Never
/// drops an `AddressSpace` under either.
pub(crate) fn reap_address_spaces_in_region(base: u64, end: u64) {
    use address_space_sweep::Holding;
    let mut cursor = 0;
    loop {
        // The registry's lock first, then `IPC_TABLES` under it (61 above 60). Both are released
        // at the end of this block, before the victim drops.
        let taken = {
            let mut spaces = USER_SPACES.lock();
            crate::sched::with_holders(|binder| {
                address_space_sweep::take_next(&mut *spaces, cursor, |entry| {
                    let root = entry.space.root.physical_address();
                    let holding = match entry.bound {
                        None => Holding::Unbound,
                        Some(holder) => match binder(holder) {
                            crate::sched::Binder::Gone => Holding::Gone,
                            crate::sched::Binder::Corpse => Holding::Corpse,
                            crate::sched::Binder::CanRun => Holding::CanRun,
                        },
                    };
                    address_space_sweep::sweep_takes(
                        holding,
                        base <= root.get() && root.get() < end,
                    )
                })
            })
        };
        let Some((slot, victim)) = taken else { break };
        cursor = slot + 1;
        drop(victim);
    }
}

/// Put a space the kernel built into the registry, unbound, and return its name: how a kernel
/// spawn path that builds a process the way userspace does (`CONFIGURE` by name) gets one. Named for
/// milestone 19c.3's unwind path, which it no longer serves: since §249 a refused bind leaves the
/// space where it was.
pub fn readopt_user_address_space(space: AddressSpace) -> Option<u64> {
    USER_SPACES
        .lock()
        .insert_with_key(|_| Registered { space, bound: None })
        .ok()
        .map(generational_table::Key::to_bits)
}

#[cfg(test)]
mod tests {
    //! The registry's refusal path, reached by filling the table with entries that stand in for
    //! live spaces.

    use super::*;

    /// The region a placeholder claims to be lent: a name no region carries.
    const PLACEHOLDER_REGION: u64 = u64::MAX;

    /// An entry that holds nothing, so the table can be filled without building real spaces. It is
    /// never dropped: its `Drop` would give back a root, a region count and an ASID it never had.
    fn placeholder() -> Registered {
        Registered {
            space: AddressSpace {
                root: PageFrame::from_physical_address(PhysicalMemoryAddress::new(0)),
                asid: 0,
                backing: Backing::Lent(PLACEHOLDER_REGION),
                current_cpu_page: None,
                thread_pages: [PhysicalMemoryAddress::new(0);
                    moho_abi::current_cpu::THREAD_PAGE_SLOTS],
                thread_pages_made: 0,
                thread_pages_in_use: 0,
                live: false,
                #[cfg(feature = "coverage")]
                instrumented: false,
            },
            bound: None,
        }
    }

    /// A registration the full registry refuses gives its ASID back exactly once: the refused
    /// space's `Drop` frees it, and nothing frees it again (the allocator's debug check panics on
    /// a second free).
    #[test_case]
    fn a_refused_registration_frees_its_asid_once() {
        let region = crate::memory_region::create(8).expect("a fresh region");
        let next = {
            let mut asids = ASIDS.lock();
            let asid = asids.alloc().expect("a free ASID");
            asids.free(asid);
            asid
        };

        {
            let mut spaces = USER_SPACES.lock();
            while spaces.insert_with_key(|_| placeholder()).is_ok() {}
        }
        let refused = user_address_space_create(region);
        loop {
            let mut spaces = USER_SPACES.lock();
            let Some(name) = spaces
                .iter()
                .find(|(_, entry)| matches!(entry.space.backing, Backing::Lent(PLACEHOLDER_REGION)))
                .map(|(name, _)| name)
            else {
                break;
            };
            core::mem::forget(spaces.remove(name));
        }

        assert!(refused.is_err(), "a full registry must refuse the space");
        {
            let mut asids = ASIDS.lock();
            assert_eq!(
                asids.alloc(),
                Some(next),
                "the refused space's ASID must be free again"
            );
            asids.free(next);
        }
        crate::sched::reclaim_region(region).expect("reclaim the region");
    }
}
