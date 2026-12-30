//! What a capability in nife can point at.
//!
//! The table itself is `partsfoundry/capability_table`, the repository the kernel pins, which is pure logic and knows nothing about this file.
//! This is the kernel's half: **the set of nouns.**
//!
//! DECISIONS §10, notes/capabilities.md, and nifeos/record:notes/capability-objects.md for each object.
//!
//! Name: provisional, minted 2026-10-27 (UTC) by lane capability-sweep-3. The header above calls
//! the file the set of nouns a capability points at.

use core::num::NonZeroU64;

use memory_address_kinds::PhysicalMemoryAddress;

/// Every kind of thing a process can be handed: the kernel's set of nouns. Each variant is a
/// decision, and nifeos/record:notes/capability-objects.md says why each is here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Object {
    /// An IPC endpoint, by generational name in the scheduler's registry, and the capability's
    /// badge. `WRITE` lets the holder `SEND` and `READ` lets it `RECEIVE`. The badge is a `u64` the
    /// kernel delivers to a server's `RECEIVE_CAPABILITY` so it can tell apart clients sharing one
    /// endpoint; `0` is unbadged, and `moho_abi::rendezvous::BADGE` sets one once (milestone 599 (a
    /// frame per filesystem client channel)). See nifeos/record:notes/capability-objects.md.
    Rendezvous(crate::sched::RendezvousId, u64),

    /// **A memory region** (milestone 11): a capability to a chunk of raw physical memory the
    /// process may retype into pages. Invoking it grows the process's address space out of its
    /// own budget, and the kernel allocates nothing to do it. See `kernel/src/memory_region.rs`.
    MemoryRegion(u64),

    /// A hardware interrupt, by INTID. The holder may `WAIT` for it and `ACKNOWLEDGE` it; the kernel's
    /// handler masks the line and turns the interrupt into a message, so a driver owns an interrupt
    /// without owning any privilege.
    ///
    /// Name: ratified 2026-10-27 (#2797).
    #[doc(alias = "irq")]
    Interrupt(u32),

    /// A contiguous run of physical pages, by base address and page count, that the holder may map
    /// and delegate: the shared-memory capability of §10 (process model: capability-based,
    /// microkernel). `PageFrame::MAP` maps the whole run, and `PageFrame::REVOKE` unmaps it and
    /// deletes every capability naming it (§102 (a Frame names a run of pages)). The count is
    /// `NonZeroU64` because a zero-page run would underflow every end address derived from it. See
    /// nifeos/record:notes/capability-objects.md and nifeos/record:notes/frames.md.
    PageFrame(PhysicalMemoryAddress, NonZeroU64),

    /// A contiguous run of a device's MMIO pages, by base address and page count: the authority to
    /// map one device's register window with device memory attributes (uncacheable, unreordered),
    /// which a `PageFrame`'s cacheable mapping must never give MMIO. `AddressSpace::MAP_INTO` maps
    /// the whole run, and `PageFrame::REVOKE` on it takes the whole run back (§102 (a Frame names a
    /// run of pages) gave `PageFrame` the same count). The count is `NonZeroU64` for `PageFrame`'s
    /// reason. The kernel mints one per known device, in `boot_progenitor`,
    /// `spawn_elf_child_builder` and the system tests, for the progenitor to delegate; no method
    /// mints or narrows one. See nifeos/record:notes/capability-objects.md.
    DeviceFrame(u64, NonZeroU64),

    /// A one-shot reply channel to a blocked caller, named by the caller's thread id and the call
    /// it is in, so one kept past its call answers nothing. The kernel
    /// mints one at a `CALL` rendezvous and hands it to the server; invoking it delivers the reply
    /// to exactly that caller and consumes the capability. See §12 (call/reply IPC: a one-shot
    /// reply capability) and notes/ipc-naming.md.
    Reply(crate::thread::ThreadId, crate::thread::CallId),

    /// **An address space under construction** (milestone 19b), by generational name in the
    /// user address-space registry. The object itself is its L0 root page, resident in the page
    /// retyped from its creator's untyped; the kernel-side record (ASID, backing region) sits
    /// behind this name. `WRITE` lets the holder map frames into it; nothing can run in it
    /// until TCBs arrive (19c).
    AddressSpace(u64),

    /// **A thread under construction** (milestone 19c.3), by generational `ThreadId`: an embryo TCB a
    /// process is assembling. `WRITE` lets the holder configure, grant into, and start it. The
    /// `ThreadId` is stale-safe like every generational name, so a capability outliving its thread
    /// resolves to nothing rather than to a stranger.
    ThreadControlBlock(crate::thread::ThreadId),

    /// **A notification** (milestone 151 (notification objects), DECISIONS §101 (notification objects)), by generational name in the
    /// scheduler's notification registry: a data word and a wait queue in a page retyped from its
    /// creator's region. `WRITE` signals it and binds it to a thread; `READ` waits on it and polls
    /// it. Same payload width as `Rendezvous`, so the assertion below on a slot's size still holds.
    Notification(crate::sched::NotificationId),

    /// **A timer** (milestone 106 (a wait that ends on either the interrupt or the deadline),
    /// DECISIONS §147 (a timer a userspace service cannot hold)), by generational name in the
    /// scheduler's timer registry: one armed deadline and the notification it signals, in a page
    /// retyped from its creator's region. `WRITE` arms and cancels it. *(Provisional, with its
    /// method numbers.)*
    Timer(crate::sched::TimerId),

    /// A process (milestone 812 (`std::thread::spawn` runs real threads in one address space), §269
    /// (how threads share a process) forks 1, 3 and 5), by generational name over the scheduler's
    /// process registry: the capability table its threads share, the space they run in, its
    /// supervision and its end. `BIND` on it joins a thread (`moho_abi::process`).
    Process(crate::sched::ProcessId),

    /// A virtio device's **transport**, by generational name (into the kernel's virtio device
    /// table). The name goes stale when the device is released (§16 (object revocation), amendment of 2026-10-27), so
    /// it never resolves to the device that takes the slot next.
    ///
    /// The DMA-confinement capability. The device has no IOMMU, so the kernel keeps the two
    /// DMA-critical powers (programming the queue's ring addresses and ringing the device) and
    /// validates that every descriptor stays within the driver's own DMA region before the device
    /// sees it. The holder drives the device (status, features, submit) through this, but cannot
    /// point it outside its region. See `kernel/src/virtual_io.rs`.
    #[doc(alias = "virtio")]
    VirtualIo(u64),

    /// A contiguous range of x86 I/O ports, by base port and count, enforced by the TSS I/O
    /// permission bitmap rather than the MMU. The holder may execute `in`/`out` on `[base, base +
    /// count)` from ring 3 and on no other port. The capability must carry `WRITE`, because the
    /// bitmap cannot grant `in` without `out` (`sched::thread_control_block_insert_from`). `x86_64`
    /// only: the other architectures have no port space. See nifeos/record:notes/capability-objects.md and
    /// `kernel/src/arch/x86_64/segments.rs`.
    #[cfg(target_arch = "x86_64")]
    PortRange(u16, u16),

    /// **The authority to restart the machine** (milestone 805 (`reboot` at the prompt), DECISIONS
    /// §251 (restarting the machine is a kernel object the progenitor hands out)). No payload: the
    /// kernel stores nothing in it and it names no device, because PSCI, SBI SRST and a PC's reset
    /// register are all "the machine" and none of them is a page or a port a holder could be given
    /// instead.
    ///
    /// The kernel mints exactly one, at boot, into the progenitor's table, and nothing else mints
    /// one: no retype makes it, so it has no `moho_abi::object_type` number. Its one method is
    /// `moho_abi::reboot::REBOOT`; see kernel/src/reboot.rs.
    ///
    /// Name: provisional, milestone 805's lane, 2026-10-06 (UTC).
    Reboot,
}

/// A capability: an object and the rights its holder has over it. Name: provisional, minted
/// 2026-10-27 (UTC) by lane capability-sweep-6, spelled out from `Cap` under the capability ruling
/// of 2026-10-06 (UTC).
pub type Capability = capability_table::Capability<Object>;

// A slot is 32 bytes: `Object` is as wide as `PageFrame`, its widest variant, plus the rights.
// §102's slot-count arithmetic assumed 24; these pin the real figure. When they fire, update them
// and re-read §102. nifeos/record:notes/capability-objects.md has the arithmetic.
const _: () = assert!(core::mem::size_of::<Object>() == 24);
const _: () = assert!(core::mem::size_of::<Capability>() == 32);

/// A thread's capability table: [`CAPABILITY_TABLE_SLOTS`] slots fixed at the type, so creating one
/// cannot allocate. A full table fails silently (the progenitor dies before a console exists), so
/// the size is a measured peak plus headroom, [`CAPABILITY_TABLE_PEAK_MEASURED`].
///
/// 64 is calef's ruling of 2026-10-04 (UTC), milestone 754 (the capability table grows to 64
/// slots). The fault slot is 63. Per-process sizing is
/// `nifeos/record:design/roadmap/0778-capability-tables-sized-per-process.md`. See nifeos/record:notes/capability-objects.md.
pub const CAPABILITY_TABLE_SLOTS: usize = 64;

// `capability_table::MAXIMUM_SLOTS` is the most slots any table may have; the type refuses more at
// compile time, and this repeats it where the next raise will be typed.
const _: () = assert!(
    CAPABILITY_TABLE_SLOTS <= capability_table::MAXIMUM_SLOTS,
    "a capability table has at most capability_table::MAXIMUM_SLOTS slots"
);
// The table's layout, pinned: 64 slots of 32 bytes, a `u64` generation counter per slot, the
// free-slot and retired-slot sets of four `u64` words each (one per 64 of `MAXIMUM_SLOTS`,
// whatever this table's size) and three `u16` counts, rounded to eight. If this fires,
// `crate::thread`'s page-fit check is the next thing to read.
const _: () = assert!(core::mem::size_of::<CapabilityTable>() == 2632);

/// **A thread's table, and the only way into it.** It reads as the crate's table does (`Deref`), and
/// changes only through the methods here. The inner table is private and there is no `DerefMut`, so
/// a path outside this module that filed a capability without raising [`HIGHEST_LEN`] would not
/// compile.
///
/// Each wrapper is `#[inline(always)]` so the debug build the icount tripwire measures adds no call
/// for it.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane capability-highest-len, the name the alias it
/// replaced had.
pub struct CapabilityTable(capability_table::CapabilityTable<Object, CAPABILITY_TABLE_SLOTS>);

impl core::ops::Deref for CapabilityTable {
    type Target = capability_table::CapabilityTable<Object, CAPABILITY_TABLE_SLOTS>;

    #[inline(always)]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl CapabilityTable {
    /// An empty table of [`CAPABILITY_TABLE_SLOTS`] slots.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by lane capability-highest-len, after the crate's
    /// method of the same name.
    pub const fn new() -> Self {
        Self(capability_table::CapabilityTable::new())
    }

    /// Run `fill` on the inner table and raise [`HIGHEST_LEN`] when the table went past its own
    /// record. Two reads of the table the caller already holds, and no shared word otherwise.
    #[inline(always)]
    fn fill(
        &mut self,
        fill: impl FnOnce(
            &mut <Self as core::ops::Deref>::Target,
        ) -> Result<capability_table::Key, Error>,
    ) -> Result<capability_table::Key, Error> {
        let before = self.0.peak_occupied_slots();
        let key = fill(&mut self.0);
        let after = self.0.peak_occupied_slots();
        if after != before {
            raise_highest_len(after);
        }
        key
    }

    /// The crate's `insert`: the first free slot.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by lane capability-highest-len, after the crate's
    /// method of the same name.
    #[inline(always)]
    pub fn insert(&mut self, capability: Capability) -> Result<capability_table::Key, Error> {
        self.fill(|table| table.insert(capability))
    }

    /// The crate's `insert_at`: the empty slot numbered `slot`.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by lane capability-highest-len, after the crate's
    /// method of the same name.
    #[inline(always)]
    pub fn insert_at(
        &mut self,
        slot: u64,
        capability: Capability,
    ) -> Result<capability_table::Key, Error> {
        self.fill(|table| table.insert_at(slot, capability))
    }

    /// The crate's `insert_at_or_above`: the first free slot at or above `floor`.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by lane capability-highest-len, after the crate's
    /// method of the same name.
    #[inline(always)]
    pub fn insert_at_or_above(
        &mut self,
        floor: u64,
        capability: Capability,
    ) -> Result<capability_table::Key, Error> {
        self.fill(|table| table.insert_at_or_above(floor, capability))
    }

    /// The crate's `remove`.
    #[inline(always)]
    pub(crate) fn remove(&mut self, key: capability_table::Key) -> Result<Capability, Error> {
        self.0.remove(key)
    }

    /// The crate's `remove_matching`.
    #[inline(always)]
    pub(crate) fn remove_matching(&mut self, matches: impl FnMut(&Object) -> bool) -> usize {
        self.0.remove_matching(matches)
    }
}

/// The most slots any [`CapabilityTable`] has ever had occupied. Its `fill` alone raises this, apart
/// from the two test hooks below.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane capability-highest-len.
static HIGHEST_LEN: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// Raise [`HIGHEST_LEN`] to `len` if it is higher. `#[cold]`: a table passes its own record at most
/// [`CAPABILITY_TABLE_SLOTS`] times in its life.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane capability-highest-len.
#[cold]
#[inline(never)]
fn raise_highest_len(len: usize) {
    HIGHEST_LEN.fetch_max(len, core::sync::atomic::Ordering::Relaxed);
}

/// **Answer [`HIGHEST_LEN`] and start it again at zero**, so a test can see which call raised it.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane capability-highest-len.
#[cfg(feature = "system_tests")]
pub fn take_highest_len() -> usize {
    HIGHEST_LEN.swap(0, core::sync::atomic::Ordering::Relaxed)
}

/// Put back a mark [`take_highest_len`] answered, unless the boot has passed it since.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane capability-highest-len.
#[cfg(feature = "system_tests")]
pub fn restore_highest_len(len: usize) {
    raise_highest_len(len);
}

/// The bits of a [`capability_table::Key`] that hold its slot index, the low 16 as that type
/// documents; the slot's generation sits above them.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane pin-capability-table-pre-1.
pub const KEY_INDEX_MASK: u64 = 0xFFFF;

// Every slot of a thread's table has an index the mask can hold.
const _: () = assert!(CAPABILITY_TABLE_SLOTS as u64 - 1 <= KEY_INDEX_MASK);

/// **The slot number a key names**, without its generation: what the kernel's own fixed-slot
/// conventions (the fault slot, a joining embryo's slots) compare, since they name a slot by its
/// number and not by a key somebody was handed.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane pin-capability-table-pre-1.
pub const fn slot_index(key: capability_table::Key) -> u64 {
    key.bits() & KEY_INDEX_MASK
}

/// **The key of the occupied slot numbered `index`** in `table`, at whatever generation that slot
/// has reached, or `None` when the slot is empty or past the table. For a fixed-slot convention
/// only: a handle a holder passes in is a whole key, and `Key::from_bits` reads it, so a key from
/// before a removal is refused rather than found.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane pin-capability-table-pre-1.
pub fn occupied_key(table: &CapabilityTable, index: u64) -> Option<capability_table::Key> {
    table
        .iter()
        .map(|(key, _)| key)
        .find(|&key| slot_index(key) == index)
}

/// The progenitor's peak capability count on `script/swish-check`'s graphical legs: 48 of
/// [`CAPABILITY_TABLE_SLOTS`], measured on aarch64, the higher of the aarch64 and riscv64 legs, on
/// the boot with a gpu and a virtio keyboard. Aarch64's entropy source is a direct grant over PCIe
/// since milestone 1203 (the aarch64 and riscv64 runners move virtio to PCI behind their IOMMU),
/// which holds one more than the mediated one did. One more is the supervision endpoint a
/// `graphical_terminal` session program faults to, which the spawn service surveys to learn when
/// to destroy the session's region.
/// One of the 48 is the real-time clock's grant, which the progenitor holds from the hand-over
/// until it starts the supervision tree; the clock's propose endpoint comes after the peak. A
/// record, not a target: [`report_peak`] says on the console when a boot goes past it, and
/// `script/swish-check` fails on that sentence. When it fires, measure and update this rather
/// than raising the slot count. nifeos/record:notes/capability-objects.md has the measurement,
/// boot by boot, and what it is made of.
pub(crate) const CAPABILITY_TABLE_PEAK_MEASURED: usize = 48;

// The headroom is what this pair means, so the two cannot silently invert.
const _: () = assert!(CAPABILITY_TABLE_PEAK_MEASURED < CAPABILITY_TABLE_SLOTS);

/// The highest peak [`report_peak`] has already said out loud, so the same number is not printed
/// twice by two cores or on two passes.
static PEAK_REPORTED: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// What the previous idle pass saw, which is half of the coalescing. See [`report_peak`].
static PEAK_LAST_PASS: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// How many consecutive idle passes have seen the same peak. The other half of the coalescing.
static PEAK_STABLE_PASSES: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);

/// How many idle passes the mark must stay still before [`report_peak`] believes the climb is over.
/// A coalescing window, not a margin on the measurement: too few prints a line at each IPC pause in
/// the progenitor's climb, and no value can make the peak wrong. See nifeos/record:notes/capability-objects.md.
const PEAK_STABLE_PASSES_NEEDED: usize = 16;

/// Say the boot's capability-slot high-water mark once it has stopped moving. Called from the
/// scheduler's idle loop. It waits for [`PEAK_STABLE_PASSES_NEEDED`] passes with the mark
/// unchanged, and `fetch_max` lets exactly one caller report a new peak, so a four-core machine
/// prints one line. The number is [`HIGHEST_LEN`], the highest any table reached.
///
/// # BUGS
///
/// - It names no thread: finding the table's owner would mean a walk under the scheduler lock.
pub(crate) fn report_peak() {
    use core::sync::atomic::Ordering;
    let (peak, ceiling) = (HIGHEST_LEN.load(Ordering::Relaxed), CAPABILITY_TABLE_SLOTS);
    if peak == 0 {
        return;
    }
    if PEAK_LAST_PASS.swap(peak, Ordering::Relaxed) != peak {
        PEAK_STABLE_PASSES.store(0, Ordering::Relaxed);
        return;
    }
    if PEAK_STABLE_PASSES.fetch_add(1, Ordering::Relaxed) < PEAK_STABLE_PASSES_NEEDED {
        return;
    }
    if PEAK_REPORTED.fetch_max(peak, Ordering::Relaxed) >= peak {
        return;
    }
    announce_peak(peak, ceiling);
}

/// Say the gauge out loud. Split from [`report_peak`] so the test kernel leaves out the whole
/// sentence. The test kernel counts and does not print: the guest suite's transcript is a gate's
/// input that a third writer would split, and the interactive boot's record is the wrong yardstick
/// for the suite's workload.
#[cfg(not(any(test, feature = "system_tests")))]
fn announce_peak(peak: usize, ceiling: usize) {
    if peak > CAPABILITY_TABLE_PEAK_MEASURED {
        crate::println!(
            "  capability slots: {peak} of {ceiling} at peak, ABOVE the \
             {CAPABILITY_TABLE_PEAK_MEASURED} recorded in kernel/src/capability_object.rs"
        );
        return;
    }
    crate::println!("  capability slots: {peak} of {ceiling} at peak");
}

/// See the other arm: the test kernel counts and does not print.
#[cfg(any(test, feature = "system_tests"))]
fn announce_peak(_peak: usize, _ceiling: usize) {}

// The ABI names the reserved fault slot as `CAPABILITY_TABLE_SLOTS - 1`, so the two constants
// must agree or the kernel would read the fault endpoint from a different slot than the
// supervisor wrote it to.
const _: () = assert!(CAPABILITY_TABLE_SLOTS as u64 == moho_abi::CAPABILITY_TABLE_SLOTS);

pub use capability_table::{Error, Rights};

// The rights vocabulary is written twice, in two crates that cannot see each other: `moho_abi::rights`
// is what userspace names a right with, `capability_table::Rights` what the kernel means by one. These
// make a right added to one and not the other a compile error rather than a delegation that drops a
// bit at `from_bits_truncate`. See nifeos/record:notes/capability-objects.md.
const _: () = assert!(Rights::READ.bits() as u64 == moho_abi::rights::READ);
const _: () = assert!(Rights::WRITE.bits() as u64 == moho_abi::rights::WRITE);
const _: () = assert!(Rights::GRANT.bits() as u64 == moho_abi::rights::GRANT);
const _: () = assert!(Rights::ENUMERATE.bits() as u64 == moho_abi::rights::ENUMERATE);
const _: () = assert!(Rights::BIND.bits() as u64 == moho_abi::rights::BIND);

/// **Every right the system call interface names**: [`Rights::ALL`] without `REVOKE`. The kernel
/// mints with this where it means "every right", and [`interface_rights`] masks what a caller asks
/// for with it, so no capability carries `REVOKE` and no caller can ask for it. `REVOKE` is a right
/// in `capability_table` that nothing consults; it joins the interface with milestone 1128 (the Moho
/// review's rulings: the order in which they land) step 12, and this constant becomes
/// `Rights::ALL` then.
///
/// Name: provisional, minted 2026-11-25 (UTC) by lane kernel-takes-sized-capability-table.
pub const INTERFACE_RIGHTS: Rights = Rights::from_bits_truncate(moho_abi::rights::ALL as u32);

// **`INTERFACE_RIGHTS` is exactly the ABI's vocabulary and no more.** Both directions are
// load-bearing and they fail differently. A bit in `moho_abi::rights` that is missing here is a
// right userspace can name and [`interface_rights`] masks to zero, so a delegation asking for it
// succeeds while conferring nothing. A bit here with no ABI name is a right the kernel honors that
// no caller can ask for by name, which is how a hand-listed set drifts into granting more than any
// manifest says.
const _: () = assert!(
    INTERFACE_RIGHTS.bits() as u64
        == moho_abi::rights::READ
            | moho_abi::rights::WRITE
            | moho_abi::rights::GRANT
            | moho_abi::rights::ENUMERATE
            | moho_abi::rights::BIND
);
// `REVOKE` stays outside the interface until the interface names it. `Rights::ALL` holds it, so a
// mint with `Rights::ALL` in the kernel would hand it out; this and the one above pin the gap.
const _: () = assert!(!INTERFACE_RIGHTS.allows(Rights::REVOKE));
const _: () = assert!(INTERFACE_RIGHTS.union(Rights::REVOKE).bits() == Rights::ALL.bits());

/// **The rights a caller's argument word asks for**, as the kernel reads them: the low 32 bits,
/// masked to [`INTERFACE_RIGHTS`]. A bit the interface does not name confers nothing, `REVOKE`'s
/// included, so a caller that asks for it is answered as if it had not.
///
/// Name: provisional, minted 2026-11-25 (UTC) by lane kernel-takes-sized-capability-table.
pub const fn interface_rights(word: u64) -> Rights {
    Rights::from_bits_truncate(word as u32).intersection(INTERFACE_RIGHTS)
}

// `moho_abi::rights` is `u64` and `Rights` is `u32`, and the system call path narrows with `a1 as u32`
// (`SEND_CAPABILITY` and `CAPABILITY_INSERT` in kernel/src/system_call.rs). A right defined at bit 32 or above would
// therefore be truncated to nothing on the way in, silently, and the delegation would appear to
// succeed. Nothing about the ABI's type stops somebody writing `1 << 32`; this does.
const _: () = assert!(
    moho_abi::rights::READ
        | moho_abi::rights::WRITE
        | moho_abi::rights::GRANT
        | moho_abi::rights::ENUMERATE
        | moho_abi::rights::BIND
        <= u32::MAX as u64
);

impl Object {
    /// **How many page frames a holder of this object may map into itself**: a `PageFrame` run's
    /// length, and zero for everything else. What `user::entry::run_with` sizes a new process's
    /// region by, so the revocation log has room for every page it maps from a grant.
    ///
    /// Name: provisional.
    pub const fn mappable_pages(&self) -> u64 {
        match self {
            Object::PageFrame(_, count) => count.get(),
            _ => 0,
        }
    }
}

/// A capability naming an endpoint, with the given rights.
///
/// **`WRITE` lets the holder `SEND`; `READ` lets it `RECEIVE`.** Hand the two ends of one endpoint
/// out with opposite rights and you have a one-way pipe that neither side can run backwards.
///
/// Name: provisional, minted 2026-10-27 (UTC) by lane capability-sweep-3. Spelled out from
/// `rendezvous_capability` under the capability ruling of 2026-10-06 (UTC).
pub fn rendezvous_capability(ep: crate::sched::RendezvousId, rights: Rights) -> Capability {
    Capability::new(Object::Rendezvous(ep, 0), rights)
}

/// An endpoint capability carrying a **badge** (milestone 599, provisional). The kernel delivers
/// `badge` to a server's `RECEIVE_CAPABILITY` when this capability's holder `CALL`s or `SEND_CAPABILITY`s here, so a
/// server serving many clients on one endpoint can tell them apart. `badge` `0` is unbadged and
/// equivalent to [`rendezvous_capability`]; a non-zero badge is minted once by `moho_abi::rendezvous::BADGE` and
/// then rides through delegation unchanged, because `SEND_CAPABILITY` and `CAPABILITY_INSERT` copy the object.
///
/// Name: provisional, minted 2026-10-27 (UTC) by lane capability-sweep-3. Spelled out from
/// `rendezvous_capability_badged` under the capability ruling of 2026-10-06 (UTC).
pub fn rendezvous_capability_badged(
    ep: crate::sched::RendezvousId,
    rights: Rights,
    badge: u64,
) -> Capability {
    Capability::new(Object::Rendezvous(ep, badge), rights)
}

/// A capability naming a hardware interrupt. `READ` lets the holder `WAIT` and `ACKNOWLEDGE` it.
///
/// Name: ratified 2026-10-27 (#2797).
#[doc(alias = "irq")]
pub fn interrupt_capability(intid: u32) -> Capability {
    Capability::new(Object::Interrupt(intid), Rights::READ)
}

/// An interrupt capability with explicit rights (milestone 19d.2b): the progenitor holds one with `GRANT`
/// so it can delegate the interrupt to a driver it builds.
///
/// Name: ratified 2026-10-27 (#2797).
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
#[doc(alias = "irq")]
pub fn interrupt_capability_rights(intid: u32, rights: Rights) -> Capability {
    Capability::new(Object::Interrupt(intid), rights)
}

/// A capability to an untyped region with every interface right but `GRANT`: the spend-only budget a leaf
/// child is handed. The holder may retype, `SPLIT`, `MAP` and `DESTROY` but not delegate, since
/// `SEND_CAPABILITY` and `CAPABILITY_INSERT` gate on `GRANT`. A retype mints its budget's rights (milestone 824
/// (a retype mints no right its budget lacks)), so a leaf can use what it carves and lend none of
/// it. See nifeos/record:notes/capability-objects.md.
///
/// Name: provisional, minted 2026-10-27 (UTC) by lane capability-sweep-3. Spelled out from
/// `memory_region_capability` under the capability ruling of 2026-10-06 (UTC).
pub fn memory_region_capability(region: u64) -> Capability {
    Capability::new(Object::MemoryRegion(region), SPEND_ONLY)
}

/// **A budget whose holder lends what it carves from it**: every interface right, `GRANT` included. Since
/// milestone 824 (a retype mints no right its budget lacks) a frame or object carries its budget's
/// rights, so a program that retypes a page and `SEND_CAPABILITY`s it, or builds a child and endows it,
/// needs `GRANT` on the budget itself; [`memory_region_capability`] withholds it. The kernel-side harnesses
/// hand this to exactly those programs. It is [`memory_region_root_capability`]'s rights under a name that
/// says why, since none of these holders is the root.
///
/// Name: provisional (milestone 824's lane, 2026-10-12 UTC).
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
pub fn memory_region_lending_capability(region: u64) -> Capability {
    Capability::new(Object::MemoryRegion(region), INTERFACE_RIGHTS)
}

/// The rights of the spend-only budget [`memory_region_capability`] mints: [`INTERFACE_RIGHTS`] without
/// `GRANT`, the kernel's spelling of `moho_abi::rights::SPEND_ONLY`, which a userspace builder hands its
/// leaves. Name: provisional (milestone 824's lane, 2026-10-12 UTC).
pub const SPEND_ONLY: Rights = Rights::from_bits_truncate(moho_abi::rights::SPEND_ONLY as u32);

// `moho_abi::rights::ALL` is what userspace hands a builder and `INTERFACE_RIGHTS` what the kernel's
// root budget carries; a right added to one and not the other would make a builder's objects
// silently narrower than the progenitor's.
const _: () = assert!(INTERFACE_RIGHTS.bits() as u64 == moho_abi::rights::ALL);

/// A capability to an untyped region with explicit rights. Its one caller is
/// [`memory_region_root_capability`]; `MemoryRegion::SPLIT` mints through `Capability::mint_child`, whose
/// `split_never_widens_rights` proof pins a child's rights to its parent's. Rights are set once at
/// the root and only narrow below it.
///
/// Name: provisional, minted 2026-10-27 (UTC) by lane capability-sweep-3. Spelled out from
/// `memory_region_capability_rights` under the capability ruling of 2026-10-06 (UTC).
pub fn memory_region_capability_rights(region: u64, rights: Rights) -> Capability {
    Capability::new(Object::MemoryRegion(region), rights)
}

/// The delegable root untyped the kernel hands the progenitor at boot, with [`INTERFACE_RIGHTS`]. Every
/// right on every object comes from here, since a retype mints its budget's rights, and rights only
/// narrow below it (a `SPLIT` child inherits, `CAPABILITY_INSERT` narrows). `ENUMERATE` lets
/// `MemoryRegion::USAGE` answer what the region was spent on. See nifeos/record:notes/capability-objects.md.
///
/// Name: provisional, minted 2026-10-27 (UTC) by lane capability-sweep-3. Spelled out from
/// `memory_region_root_capability` under the capability ruling of 2026-10-06 (UTC).
pub fn memory_region_root_capability(region: u64) -> Capability {
    memory_region_capability_rights(region, INTERFACE_RIGHTS)
}

/// A capability to a virtio device's transport. `WRITE` lets the holder operate it.
pub(crate) fn virtual_io_capability(id: u64) -> Capability {
    Capability::new(Object::VirtualIo(id), Rights::WRITE)
}

/// A virtio transport capability with explicit rights (DECISIONS §120's 2026-08-26 amendment):
/// The progenitor holds one with `GRANT` so it can delegate the device to an entropy service it builds,
/// [`interrupt_capability_rights`]'s own reason one object type over.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
pub(crate) fn virtual_io_capability_rights(id: u64, rights: Rights) -> Capability {
    Capability::new(Object::VirtualIo(id), rights)
}

/// A capability naming a contiguous range of x86 I/O ports (milestone 299). `WRITE` lets the holder
/// map it (a port is read/write by nature, like a device page); minted by the kernel for a known
/// device, the way [`device_frame_capability`] mints one for an MMIO device. The progenitor holds one with
/// `GRANT` so it can delegate the ports to the console and input drivers it builds, the same
/// disposition [`device_frame_capability`] gets on the other two architectures. `x86_64` only, like the
/// [`Object::PortRange`] it constructs: there is no port space to name elsewhere.
///
/// Name: provisional, minted 2026-10-27 (UTC) by lane capability-sweep-3. Spelled out from
/// `port_range_capability` under the capability ruling of 2026-10-06 (UTC).
#[cfg(target_arch = "x86_64")]
pub fn port_range_capability(base: u16, count: u16, rights: Rights) -> Capability {
    Capability::new(Object::PortRange(base, count), rights)
}

/// A capability naming a thread under construction (milestone 19c (run a real workload), step 19c.3), for tests that build one by
/// hand. `RETYPE_OBJECT` mints its own through the budget's `mint_child` since milestone 824.
///
/// Name: provisional, minted 2026-10-27 (UTC) by lane capability-sweep-3. Spelled out from
/// `thread_control_block_capability` under the capability ruling of 2026-10-06 (UTC).
#[cfg_attr(not(feature = "system_tests"), allow(dead_code))]
pub fn thread_control_block_capability(tid: crate::thread::ThreadId, rights: Rights) -> Capability {
    Capability::new(Object::ThreadControlBlock(tid), rights)
}

/// A capability naming a notification (milestone 151). `RETYPE_OBJECT` mints one with its budget's
/// rights (milestone 824); delegation narrows.
///
/// Name: provisional, minted 2026-10-27 (UTC) by lane capability-sweep-3. Spelled out from
/// `notification_capability` under the capability ruling of 2026-10-06 (UTC).
pub fn notification_capability(id: crate::sched::NotificationId, rights: Rights) -> Capability {
    Capability::new(Object::Notification(id), rights)
}

/// **The one reboot capability** (milestone 805), for the boot that grants it to the progenitor.
///
/// Name: ratified 2026-10-06 (#1783: capability is not abbreviated as
/// cap), from `reboot_cap`.
pub fn reboot_capability(rights: Rights) -> Capability {
    Capability::new(Object::Reboot, rights)
}

/// A capability naming a timer (milestone 106). `RETYPE_OBJECT` mints one with its budget's rights
/// (milestone 824); delegation narrows.
///
/// Name: provisional, minted 2026-10-27 (UTC) by lane capability-sweep-3. Spelled out from
/// `timer_capability` under the capability ruling of 2026-10-06 (UTC).
pub fn timer_capability(id: crate::sched::TimerId, rights: Rights) -> Capability {
    Capability::new(Object::Timer(id), rights)
}

/// A capability naming a process (milestone 812), for tests that build one by hand. `RETYPE_OBJECT`
/// mints its own with its budget's rights, `BIND` among them when the budget has it (milestone 824).
#[cfg_attr(not(feature = "system_tests"), allow(dead_code))]
pub fn process_capability(id: crate::sched::ProcessId, rights: Rights) -> Capability {
    Capability::new(Object::Process(id), rights)
}

/// A capability naming an address space under construction (milestone 19b). `RETYPE_OBJECT` mints one
/// with its budget's rights (milestone 824); delegation narrows, as everywhere.
///
/// Name: provisional, minted 2026-10-27 (UTC) by lane capability-sweep-3. Spelled out from
/// `address_space_capability` under the capability ruling of 2026-10-06 (UTC).
pub fn address_space_capability(name: u64, rights: Rights) -> Capability {
    Capability::new(Object::AddressSpace(name), rights)
}

/// A one-shot reply capability naming `call` of the caller `tid` (milestone 12 (call/reply IPC)). Minted with `WRITE` (may
/// answer) and **no `GRANT`** (cannot be delegated onward), so it is non-transferable as well as
/// single-use. The kernel is the only minter, at a `CALL` rendezvous.
pub(crate) fn reply_capability(
    tid: crate::thread::ThreadId,
    call: crate::thread::CallId,
) -> Capability {
    Capability::new(Object::Reply(tid, call), Rights::WRITE)
}

/// A capability naming a device's MMIO page (milestone 19d.2). `WRITE` lets the holder map it
/// read/write, and `READ` alone maps it read-only, still device-typed; minted by the kernel for a
/// known device. Same callers as [`Object::DeviceFrame`].
///
/// Name: provisional, minted 2026-10-27 (UTC) by lane capability-sweep-3. Spelled out from
/// `device_frame_capability` under the capability ruling of 2026-10-06 (UTC).
pub fn device_frame_capability(phys: u64, rights: Rights) -> Capability {
    device_frame_run_capability(phys, NonZeroU64::MIN, rights)
}

/// A capability naming a device's register window: `count` contiguous MMIO pages from `phys`, for a
/// device whose registers span more than one page (an xHCI controller's). `count: 1` is
/// [`device_frame_capability`]. The rights mean what they mean there.
///
/// Name: provisional (lane/811-device-frame-run, 2026-11-28 UTC), the device twin of
/// [`page_frame_run_capability`].
pub fn device_frame_run_capability(phys: u64, count: NonZeroU64, rights: Rights) -> Capability {
    Capability::new(Object::DeviceFrame(phys, count), rights)
}

/// A capability naming one physical page at `phys`, a run of 1. `READ` maps it read-only, `WRITE`
/// read/write, and `GRANT` passes it on; a fresh retype gets all three and delegation narrows them.
/// The kernel mints one directly for a page a program should hold: a DMA region, a shared buffer,
/// the clock page. [`page_frame_run_capability`] is for any other count. See nifeos/record:notes/frames.md.
///
/// Name: provisional, minted 2026-10-27 (UTC) by lane capability-sweep-3. Spelled out from
/// `page_frame_capability` under the capability ruling of 2026-10-06 (UTC).
pub fn page_frame_capability(phys: PhysicalMemoryAddress, rights: Rights) -> Capability {
    Capability::new(Object::PageFrame(phys, NonZeroU64::MIN), rights)
}

/// A capability naming a run of `count` contiguous physical pages from `phys`: one capability for a
/// DMA region or a scanout rather than one per page. `count: 1` ([`NonZeroU64::MIN`]) is
/// [`page_frame_capability`]. The count is a [`NonZeroU64`] because a `debug_assert!` would be compiled
/// out of the release build `xtask bench --release` publishes.
///
/// Name: provisional, minted 2026-10-27 (UTC) by lane capability-sweep-3. Spelled out from
/// `page_frame_run_capability` under the capability ruling of 2026-10-06 (UTC).
pub fn page_frame_run_capability(
    phys: PhysicalMemoryAddress,
    count: NonZeroU64,
    rights: Rights,
) -> Capability {
    Capability::new(Object::PageFrame(phys, count), rights)
}

/// `n` pages as a run length, refusing zero. `const`, so a caller passing a literal or a `const`
/// gets the refusal at compile time rather than at boot.
pub const fn page_frame_run_len(n: u64) -> NonZeroU64 {
    match NonZeroU64::new(n) {
        Some(count) => count,
        None => panic!("a PageFrame run must name at least one page"),
    }
}
