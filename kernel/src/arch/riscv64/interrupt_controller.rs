//! The interrupt controller, RISC-V: the PLIC, or the AIA where the device tree names one.
//!
//! The arch side of the portable `arch::interrupt_controller` surface, the twin of aarch64's GIC
//! adapter, resolving to `drivers::plic`, or to `drivers::aplic` and this hart's IMSIC interrupt
//! file (`imsic`), so the driver names stay inside `arch/` (DECISIONS §4 (kernel shape)). The
//! choice is made at [`initialize`]: the AIA when the tree names its supervisor interrupt files,
//! else the PLIC. See nifeos/record:notes/riscv-port/traps.md.
//!
//! Under the AIA an interrupt number is an IMSIC identity. A wired source keeps its APLIC source
//! number; the numbers above the sources are the message vectors [`alloc_msi_vector`] hands out,
//! so a PCI function gets a vector of its own rather than a share of an INTx line.
//!
//! # BUGS
//!
//! - Under the AIA a wired source above [`highest_wired_source`], or one the tree wires as edge or
//!   active low, is refused at boot, at the bind and at [`enable`]. OpenBSD's `aplic_intr_establish`
//!   gives each an identity and its mode.
//! - A message the last owner's function sent and nobody took can wake a vector's next owner once.
//! - A vector or wired source stays on its first hart, even when that hart goes offline.
//!
//! Name: ratified 2026-10-27 (#2797). `interrupts` already names the masking module, so this one
//! names the controller.

use core::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, AtomicUsize, Ordering};

/// Each hart's S-mode PLIC context, read from the device tree's `interrupts-extended` by
/// [`initialize_contexts`], indexed by hart id. [`CTX_UNKNOWN`] where the tree did not say, in
/// which case [`s_context_of`] falls back to the `2*hart + 1` formula.
///
/// A table, because the formula is QEMU's layout: on the JH7110 hart h's S context is `2h`. See
/// nifeos/record:notes/riscv-port/traps.md.
static S_CTX: [AtomicUsize; machine_discovery::plic::MAXIMUM_CONTEXT_HARTS] =
    [const { AtomicUsize::new(CTX_UNKNOWN) }; machine_discovery::plic::MAXIMUM_CONTEXT_HARTS];
const CTX_UNKNOWN: usize = usize::MAX;

/// Record the PLIC context layout from the device tree at physical `dtb_ptr`, once, on the boot
/// hart, before anything touches a context.
///
/// A tree that does not state it leaves the formula in force. Prints only when the layout differs
/// from the formula.
pub(crate) fn initialize_contexts(dtb_ptr: usize) {
    // SAFETY: the pointer firmware handed us, already parsed by memory::initialize on this boot,
    // named through the direct map.
    let Ok(dt) = (unsafe {
        device_tree_blob::DeviceTreeBlob::from_pointer(
            super::mmu::phys_to_virt(dtb_ptr as u64) as *const u8
        )
    }) else {
        return;
    };
    let Ok(ctx) = machine_discovery::plic::PlicContexts::from_device_tree(&dt) else {
        return;
    };
    let mut differs = false;
    for (hart, slot) in S_CTX.iter().enumerate() {
        if let Some(c) = ctx.s_context(hart) {
            slot.store(c, Ordering::Relaxed);
            differs |= c != 2 * hart + 1;
        }
    }
    if differs {
        crate::println!(
            "  plic: S contexts from the device tree differ from the 2h+1 formula (expected on \
             the JH7110: the disabled S7 shifts every context down one)"
        );
    }
}

/// Hart `hart`'s S-mode context: the device tree's answer where it gave one, the QEMU `virt`
/// formula where it did not (a hart past the table, or a tree that never said).
fn s_context_of(hart: usize) -> usize {
    match S_CTX.get(hart).map(|s| s.load(Ordering::Relaxed)) {
        Some(c) if c != CTX_UNKNOWN => c,
        _ => 2 * hart + 1,
    }
}

/// This hart's S-mode PLIC context, which the external-interrupt handler claims against. The
/// logical cpu id is the hart id, so it is derived from [`S_CTX`].
pub(crate) fn this_s_context() -> usize {
    s_context_of(crate::cpu::id())
}

/// Each source's target PLIC context, or [`CTX_UNASSIGNED`] until the first `enable` chooses one.
/// Assigned once and stable, so a claim and its completion land on one context. Indexed by source
/// number; QEMU `virt`'s are small (the UART is 10, virtio-mmio 1..8).
const CTX_UNASSIGNED: u16 = u16::MAX;
const MAXIMUM_SOURCES: usize = 128;
static SOURCE_CTX: [AtomicU16; MAXIMUM_SOURCES] =
    [const { AtomicU16::new(CTX_UNASSIGNED) }; MAXIMUM_SOURCES];

/// Round-robin cursor spreading device sources over the online harts, the twin of the GIC's
/// `ITARGETSR` distribution.
#[doc(alias = "irq")]
static NEXT_INTERRUPT_HART: AtomicUsize = AtomicUsize::new(0);

/// The PLIC context `source` targets: its stable assignment, or else the next online hart's S
/// context, opened and recorded. Only online harts, which set `SEIE`, are chosen.
fn target_context(source: u32) -> usize {
    let slot = &SOURCE_CTX[source as usize % MAXIMUM_SOURCES];
    let existing = slot.load(Ordering::Relaxed);
    if existing != CTX_UNASSIGNED {
        return existing as usize;
    }
    // The k-th online hart, not hart k: the VisionFive 2's online set is {1,2,3}.
    let hart = crate::smp::nth_online(NEXT_INTERRUPT_HART.fetch_add(1, Ordering::Relaxed));
    let ctx = s_context_of(hart);
    // Open it before the first source lands. Threshold registers are global MMIO and opening is
    // idempotent, so any hart may do it and a race is harmless.
    crate::drivers::plic::open_context(ctx);
    // First writer wins, so a racing second enable of the same source agrees on the context.
    match slot.compare_exchange(
        CTX_UNASSIGNED,
        ctx as u16,
        Ordering::Relaxed,
        Ordering::Relaxed,
    ) {
        Ok(_) => ctx,
        Err(other) => other as usize,
    }
}

/// The context holding each source's outstanding claim, or [`CTX_UNASSIGNED`]. Set by
/// [`hold_claim`] and taken by [`enable`], which must complete against the context that claimed.
static CLAIM_CTX: [AtomicU16; MAXIMUM_SOURCES] =
    [const { AtomicU16::new(CTX_UNASSIGNED) }; MAXIMUM_SOURCES];

/// Record that `context` claimed `source` and that its driver's ACKNOWLEDGE owes the completion.
pub(crate) fn hold_claim(source: u32, context: usize) {
    CLAIM_CTX[source as usize % MAXIMUM_SOURCES].store(context as u16, Ordering::Release);
}

/// **Does a claim of `source` wait for its completion?** Tests only: the masking test reads what
/// the handler left.
#[cfg(test)]
pub(crate) fn is_claim_held(source: u32) -> bool {
    CLAIM_CTX[source as usize % MAXIMUM_SOURCES].load(Ordering::Acquire) != CTX_UNASSIGNED
}

/// An `Interrupt` capability's ACKNOWLEDGE for `intid`, and its arming at setup.
///
/// Under the PLIC: with a claim outstanding, completes it on the claiming context, so the gateway
/// forwards the next interrupt. Otherwise enables the source at its stable target hart (see
/// [`target_context`]). Under the AIA: see [`enable_identity`].
pub fn enable(intid: u32) {
    if is_aia() {
        enable_identity(intid, None);
        return;
    }
    match CLAIM_CTX[intid as usize % MAXIMUM_SOURCES].swap(CTX_UNASSIGNED, Ordering::Acquire) {
        CTX_UNASSIGNED => crate::drivers::plic::enable(intid, target_context(intid)),
        claimed => crate::drivers::plic::complete(intid, claimed as usize),
    }
}

/// **Arm `intid` at the boot hart**: the console UART's line and the virtio devices' at boot, which
/// the boot-hart lottery pins there (nifeos/record:notes/harts-and-pes.md). Arms again if the
/// source was already armed elsewhere. Nothing to do for a message vector, which is already on.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1065-riscv64-aia.
pub(crate) fn enable_at_boot_hart(intid: u32) {
    if is_aia() {
        enable_identity(intid, Some(super::boot_hartid()));
    } else {
        crate::drivers::plic::enable(intid, boot_s_context());
    }
}

/// Identities in each hart's supervisor interrupt file, when [`initialize`] chose the AIA; 0 when
/// it chose the PLIC, which is how every other function here tells the two apart.
static AIA_IDENTITIES: AtomicU32 = AtomicU32::new(0);

/// The highest APLIC source this kernel arms, with its own number as its identity; 0 where the AIA
/// has no APLIC. Message vectors are the identities above it.
static HIGHEST_WIRED_SOURCE: AtomicU32 = AtomicU32::new(0);

/// **What one message identity was handed out for**: the requester id of the PCI function it
/// belongs to, and the message that raises it.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1065-riscv64-aia, after x86_64's.
#[derive(Clone, Copy)]
struct MsiGrant {
    requester_id: u32,
    target: crate::pci::MsiTarget,
    /// Set once a driver has been bound to the identity for this function
    /// ([`confirm_route`]). With no route left, its owner is gone, and the identity may
    /// be handed on. One no driver has been bound to yet is waiting for its first.
    had_owner: bool,
}

/// **Every message identity handed out, indexed by identity**, so a function brought up again is
/// handed the one it holds, as on x86_64: a function is brought up at every driver start, and
/// restarts must not spend the band.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1065-riscv64-aia, after x86_64's.
static MSI_GRANTS: crate::sync::InterruptSafeMutualExclusionLock<
    [Option<MsiGrant>; ROUTABLE_IDENTITIES as usize],
> = crate::sync::InterruptSafeMutualExclusionLock::new(
    crate::sync::rank::MSI_GRANTS,
    [None; ROUTABLE_IDENTITIES as usize],
);

/// The route table's bound: an identity at or past it cannot be routed to a driver.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1065-riscv64-aia.
pub(super) const ROUTABLE_IDENTITIES: u32 = crate::sched::MAXIMUM_INTID as u32;

/// One bit per APLIC source, set once [`enable_identity`] has pointed the source at a hart.
static APLIC_ARMED: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];

/// **Is this machine's controller the AIA?** Fixed by [`initialize`], before `sie.SEIE` opens.
/// Public for the system tests, which expect an MSI route only here.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1065-riscv64-aia.
#[inline(always)]
pub fn is_aia() -> bool {
    AIA_IDENTITIES.load(Ordering::Relaxed) != 0
}

/// The last identity that is both in the interrupt file and in the route table.
fn last_identity() -> u32 {
    AIA_IDENTITIES
        .load(Ordering::Relaxed)
        .min(ROUTABLE_IDENTITIES - 1)
}

/// [`HIGHEST_WIRED_SOURCE`], as [`initialize`] stored it.
///
/// Name: provisional, minted 2026-12-03 (UTC) by milestone/1065-aia-bugs.
fn highest_wired_source() -> u32 {
    HIGHEST_WIRED_SOURCE.load(Ordering::Relaxed)
}

/// **Why wired source `source` cannot be armed under the AIA**, or `None` when it can, and always
/// under the PLIC.
///
/// Name: provisional, minted 2026-12-03 (UTC) by milestone/1065-aia-bugs.
fn wired_source_refusal(source: u32) -> Option<&'static str> {
    if !is_aia() {
        return None;
    }
    let Some(controller) =
        crate::memory::advanced_interrupt_architecture().and_then(|aia| aia.platform_controller)
    else {
        return Some("this machine has no APLIC");
    };
    if source == 0 || source > controller.sources {
        Some("the APLIC has no such source")
    } else if source > highest_wired_source() {
        Some("its number is past the identities kept for wired sources")
    } else if !controller.is_level_high(source) {
        Some("the device tree wires it as other than level high")
    } else {
        None
    }
}

/// **May a driver for the function `requester_id`, or for a wired device (`None`), be bound to
/// `intid`?** `Err` says why not. Called by the binder after it has published the route.
///
/// For a message vector, only while the vector is still that function's: [`alloc_msi_vector`] may
/// have handed it on since the function was brought up. Both look under `MSI_GRANTS`, and the
/// route is published before this takes it, so either the vector is found given away here, or the
/// route is found there and the vector left alone. The route is then this function's own, and the
/// vector counts as owned from here on. The answer is `Ok` for everything under the PLIC.
///
/// # BUGS
/// A bind that lost its vector holds the route until it is taken back, and the vector's new
/// driver can be refused in that moment.
///
/// Name: provisional, minted 2026-12-03 (UTC) by milestone/1065-aia-bugs.
pub(crate) fn confirm_route(intid: u32, requester_id: Option<u32>) -> Result<(), &'static str> {
    if !is_aia() {
        return Ok(());
    }
    let Some(requester_id) = requester_id else {
        return wired_source_refusal(intid).map_or(Ok(()), Err);
    };
    match MSI_GRANTS.lock().get_mut(intid as usize) {
        Some(Some(grant)) if grant.requester_id == requester_id => {
            grant.had_owner = true;
            Ok(())
        }
        _ => Err("its message vector was handed to another function"),
    }
}

/// The hart the next source or vector is given to: the online harts in turn, as under the PLIC.
fn next_interrupt_hart() -> usize {
    crate::smp::nth_online(NEXT_INTERRUPT_HART.fetch_add(1, Ordering::Relaxed))
}

/// **`enable` under the AIA.** A message-signaled identity needs nothing: its enable bit is on in
/// every interrupt file, and its device sends again when it has more to say. A wired source is
/// pointed at a hart the first time, at `hart` or else the next online one, with its own number as
/// its identity; after that the call is its driver's ACKNOWLEDGE, which re-pends the source in case
/// its line is still high (`drivers::aplic::retrigger`). A `hart` that is `Some` arms it there
/// again.
fn enable_identity(intid: u32, hart: Option<usize>) {
    if intid > highest_wired_source() && intid <= last_identity() {
        return;
    }
    if let Some(why) = APLIC_ARMED
        .get(intid as usize / 64)
        .is_none_or(|word| word.load(Ordering::Relaxed) & (1 << (intid % 64)) == 0)
        .then(|| wired_source_refusal(intid))
        .flatten()
    {
        crate::println!("  aplic: source {intid} stays off: {why}");
        return;
    }
    let (word, bit) = (intid as usize / 64, 1u64 << (intid % 64));
    let armed = APLIC_ARMED[word].fetch_or(bit, Ordering::AcqRel) & bit != 0;
    if armed && hart.is_none() {
        crate::drivers::aplic::retrigger(intid);
        return;
    }
    let hart = hart.unwrap_or_else(next_interrupt_hart);
    let index = crate::memory::advanced_interrupt_architecture()
        .and_then(|a| a.interrupt_files.hart_index(hart));
    let Some(index) = index else {
        crate::println!("  aplic: hart {hart} has no interrupt file; source {intid} stays off");
        APLIC_ARMED[word].fetch_and(!bit, Ordering::AcqRel);
        return;
    };
    crate::drivers::aplic::arm(intid, index, intid);
}

/// **Take this hart's pending external interrupts** and wake their drivers: the `S_EXTERNAL` arm of
/// the trap body, out of line so the hot section carries one call for either controller.
///
/// Under the PLIC, one claim on this hart's context, held until the driver's completion. Under the
/// AIA, every identity this hart's interrupt file has pending, each claimed through `stopei`, as
/// FreeBSD's `imsic_intr` (sys/riscv/riscv/imsic.c) loops.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1065-riscv64-aia.
#[inline(never)]
pub(crate) fn take_external_interrupts() {
    if is_aia() {
        while let Some(identity) = super::imsic::claim() {
            super::exceptions::deliver_identity(identity);
        }
    } else {
        // Claim against this hart's own context; affinity may route a source to any hart.
        let ctx = this_s_context();
        let source = crate::drivers::plic::claim(ctx);
        if source != 0 {
            super::exceptions::deliver_or_hold_source(source, ctx);
        }
    }
}

/// Reserve a vector the PCI function whose requester id is `requester_id` may deliver an MSI or
/// MSI-X message on: the first free IMSIC identity above the APLIC's sources, at the next online
/// hart's interrupt file, with the identity as the message data (RISC-V AIA, "MSI encoding"). A
/// function that already holds one is handed the same identity and message again. `None` on a PLIC
/// machine, where PCI functions raise INTx onto PLIC inputs from `mmu::PCI_INTERRUPT_NUMBER_BASE`,
/// and once every identity belongs to a function whose driver is there or still to come, when
/// `kernel/src/pci.rs` refuses the function.
///
/// With no identity free, one whose driver has gone is handed on: its route was cleared when that
/// driver left the thread table. The function that had it is stopped from sending first, as
/// OpenBSD's `imsic_intr_disestablish_msi` (sys/arch/riscv64/dev/imsic.c) frees an identity it has
/// disabled; that function is handed another when it is next brought up.
///
/// The message is edge-like, so `enable` and a driver's ACKNOWLEDGE have nothing to do for it.
/// Follows OpenBSD's `imsic_intr_establish_msi` (imsic.c); keeping the vector for the requester is
/// x86_64's `alloc_msi_vector`'s rule. See nifeos/record:notes/riscv-port/traps.md.
///
/// # BUGS
/// The vector of a function brought up and never bound, or of one with an unowned route to a
/// destroyed rendezvous, is not handed back.
pub(crate) fn alloc_msi_vector(requester_id: u32) -> Option<(u32, crate::pci::MsiTarget)> {
    if !is_aia() {
        return None;
    }
    let files = crate::memory::advanced_interrupt_architecture()?.interrupt_files;
    let band = highest_wired_source() + 1..last_identity() + 1;
    let mut grants = MSI_GRANTS.lock();
    let identity = match choose_identity(&*grants, band, requester_id, &|identity| {
        crate::sched::interrupt_route(identity).is_some()
    })? {
        Choice::Held(identity) => {
            return grants[identity as usize].as_mut().map(|grant| {
                // Its last driver is gone, so it waits for the next as a fresh vector does.
                if crate::sched::interrupt_route(identity).is_none() {
                    grant.had_owner = false;
                }
                (identity, grant.target)
            });
        }
        Choice::Free(identity) | Choice::OwnerGone(identity) => identity,
    };
    let hart = next_interrupt_hart();
    let Some(message_address) = files.message_physical_address(hart) else {
        drop(grants);
        crate::println!(
            "  msi: hart {hart} has no interrupt file; requester {requester_id:#06x} gets no vector"
        );
        return None;
    };
    // Where the IOMMU remaps messages, the device gets its own MSI page table entry and sends to
    // the identity's window page; the entry, not the device, names the hart and the identity
    // (milestone 1068 (the kernel turns interrupt remapping on where an IOMMU offers it)).
    // Elsewhere it sends straight to the file.
    let target = match super::iommu::grant_message(requester_id, identity, message_address) {
        Ok(Some(target)) => target,
        Ok(None) => crate::pci::MsiTarget {
            message_address,
            data: identity,
        },
        Err(why) => {
            drop(grants);
            crate::println!("  msi: requester {requester_id:#06x} gets no vector: {why}");
            return None;
        }
    };
    if let Some(last) = grants[identity as usize] {
        crate::pci_messages::silence_messages(last.requester_id);
        // The last owner's entry goes too, so a function that ignores its silenced MSI-X table
        // still cannot raise the identity it lost.
        super::iommu::revoke_message(last.requester_id, identity);
        crate::println!(
            "  msi: vector {identity} handed from {:#06x}, whose driver is gone, to {requester_id:#06x}",
            last.requester_id
        );
    }
    grants[identity as usize] = Some(MsiGrant {
        requester_id,
        target,
        had_owner: false,
    });
    Some((identity, target))
}

/// Which identity [`choose_identity`] found, and what it is now.
///
/// Name: provisional, minted 2026-12-03 (UTC) by milestone/1065-aia-bugs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    /// The requester's own already.
    Held(u32),
    /// Nobody's.
    Free(u32),
    /// Another function's, whose driver has gone.
    OwnerGone(u32),
}

/// Whether an identity has a route now, as [`choose_identity`] asks it.
///
/// Name: provisional, minted 2026-12-03 (UTC) by milestone/1065-aia-bugs.
type IsRouted = dyn Fn(u32) -> bool;

/// **The identity in `band` that `requester_id` is handed**: its own, else the first free one, else
/// the first whose driver has gone, so a function that restarts keeps its vector for as long as
/// there is another to take. `None` when every one has a driver or waits for its first.
///
/// Name: provisional, minted 2026-12-03 (UTC) by milestone/1065-aia-bugs.
fn choose_identity(
    grants: &[Option<MsiGrant>],
    band: core::ops::Range<u32>,
    requester_id: u32,
    is_routed: &IsRouted,
) -> Option<Choice> {
    let grant = |identity: &u32| grants.get(*identity as usize).copied().flatten();
    if let Some(held) = band
        .clone()
        .find(|identity| grant(identity).is_some_and(|g| g.requester_id == requester_id))
    {
        return Some(Choice::Held(held));
    }
    if let Some(free) = band.clone().find(|identity| grant(identity).is_none()) {
        return Some(Choice::Free(free));
    }
    band.clone()
        .find(|identity| grant(identity).is_some_and(|g| g.had_owner) && !is_routed(*identity))
        .map(Choice::OwnerGone)
}

/// **Which function holds message identity `identity`**, for the system test that restarts a
/// driver. `None` under the PLIC.
///
/// Name: provisional, minted 2026-12-03 (UTC) by milestone/1065-aia-bugs. After x86_64's.
#[cfg(feature = "system_tests")]
pub fn msi_vector_requester(identity: u8) -> Option<u32> {
    MSI_GRANTS.lock()[usize::from(identity)].map(|grant| grant.requester_id)
}

/// **How many message identities are handed out**, for the system test that restarts a driver and
/// checks that the count stays put.
///
/// Name: provisional, minted 2026-12-03 (UTC) by milestone/1065-aia-bugs. After x86_64's.
#[cfg(feature = "system_tests")]
pub fn msi_vectors_handed_out() -> u32 {
    MSI_GRANTS.lock().iter().flatten().count() as u32
}

/// The PLIC context of the boot hart's S-mode, derived because OpenSBI elects the boot hart by
/// lottery; a fixed context leaves every interrupt pending when another hart wins.
pub(crate) fn boot_s_context() -> usize {
    s_context_of(super::boot_hartid())
}

/// How many interrupts a device line delivered at bring-up: `None`, because no device here
/// interrupts without input or a disk, so `self_test`'s `device_interrupt` check reports itself
/// absent.
#[cfg_attr(
    any(test, feature = "system_tests", feature = "bench"),
    allow(dead_code)
)] // self_test reads it
pub(crate) fn device_line_interrupts() -> Option<u64> {
    None
}

/// The boot hart's half of the shared `initialize_interrupts`: bring the PLIC up on the boot hart's
/// S context, then unmask this hart.
///
/// The PLIC base is stored before `sie.SEIE` is set, so no claim goes through a zero base. Every
/// source stays disabled until [`enable`] routes it.
///
/// Name: provisional. Spelled out under the `init` ruling of 2026-10-26 (UTC), in
/// nifeos/record:design/naming/acronyms-and-abbreviations.md.
pub fn initialize() {
    if let Some(aia) = crate::memory::advanced_interrupt_architecture() {
        let identities = aia.interrupt_files.identities;
        if let Some(aplic) = aia.platform_controller {
            // SAFETY: `mmu::initialize` mapped the APLIC domain device-typed in the direct map, and
            // this is its virtual address there; this kernel is the domain's only driver.
            unsafe {
                crate::drivers::aplic::initialize(
                    super::mmu::phys_to_virt(aplic.region.start()) as usize,
                    aplic.sources,
                );
            }
            let highest =
                machine_discovery::advanced_interrupt_architecture::highest_wired_identity(
                    aplic.sources,
                    identities.min(ROUTABLE_IDENTITIES - 1),
                );
            if aplic.sources > highest {
                crate::println!(
                    "  aplic: sources {} to {} cannot be armed: the identities above {highest} are \
                     kept for message vectors, or past the route table",
                    highest + 1,
                    aplic.sources,
                );
            }
            let otherwise = (1..=highest)
                .filter(|&source| !aplic.is_level_high(source))
                .count();
            if otherwise != 0 {
                crate::println!(
                    "  aplic: {otherwise} source(s) wired as other than level high cannot be armed"
                );
            }
            HIGHEST_WIRED_SOURCE.store(highest, Ordering::Relaxed);
        }
        // Last, so no path reads the AIA as chosen before the domain is up.
        AIA_IDENTITIES.store(identities, Ordering::Release);
    } else if let Some((plic_phys, _)) = crate::memory::plic_region() {
        // SAFETY: `mmu::initialize` mapped the PLIC device-typed in the direct map, and this is its
        // virtual address there. The context is the boot hart's S context, derived rather than
        // hardcoded because OpenSBI elects the boot hart by lottery (see `boot_s_context`).
        unsafe {
            crate::drivers::plic::initialize(
                super::mmu::phys_to_virt(plic_phys) as usize,
                boot_s_context(),
            );
        }
    }
    initialize_this_cpu();
}

/// Unmask this hart's software interrupts (the reschedule IPI) and external interrupts, as it
/// joins the scheduler. The boot hart opens its context and routes sources later. Under the AIA it
/// first opens this hart's interrupt file, so every identity is deliverable here.
pub(crate) fn initialize_this_cpu() {
    let identities = AIA_IDENTITIES.load(Ordering::Acquire);
    if identities != 0 {
        super::imsic::open_this_hart(identities);
    }
    super::exceptions::enable_software_interrupts();
    // Safe before any source is routed: SEIE with nothing enabled delivers nothing.
    super::exceptions::enable_external();
}

/// Send a reschedule IPI to `target_cpu`, whose hart id it is, through SBI, which pends the
/// target's `sip.SSIP`.
pub(crate) fn send_reschedule(target_cpu: usize) {
    crate::arch::sbi_send_ipi(target_cpu);
}

/// Print this machine's interrupt controller for the machine description, with this hart's S
/// context, the number that is not architectural.
// The machine description is the only caller, and test and bench boots do not print it.
#[cfg_attr(
    any(test, feature = "system_tests", feature = "bench"),
    allow(dead_code)
)]
pub(crate) fn print_summary() {
    if let Some(aia) = crate::memory::advanced_interrupt_architecture() {
        let files = aia.interrupt_files;
        crate::println!(
            "  interrupts       : AIA, {} supervisor interrupt files at {:#018x} with {} identities",
            files.len(),
            files.region.start(),
            files.identities,
        );
        if let Some(aplic) = aia.platform_controller {
            crate::println!(
                "                     APLIC at {:#018x}, {} sources by message",
                aplic.region.start(),
                aplic.sources,
            );
        }
        return;
    }
    match crate::memory::plic_region() {
        Some((plic, _)) => crate::println!(
            "  interrupts       : PLIC at {plic:#018x}, this hart's S-mode context {}",
            this_s_context(),
        ),
        None => {
            crate::println!("  interrupts       : none (this machine's device tree names no PLIC)");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The live context table matches a fresh parse of the live tree for every online hart.
    ///
    /// The per-machine layouts are host-tested in
    /// `crates/machine_discovery/tests/riscv64_plic_contexts.rs`.
    #[test_case]
    fn the_context_table_is_the_machines_own_and_matches_the_formula_here() {
        if is_aia() {
            crate::testing::skip!("the AIA, not a PLIC, on this machine: no contexts");
        }
        let ptr = crate::DTB.load(core::sync::atomic::Ordering::Relaxed);
        // SAFETY: the pointer firmware handed us, already parsed several times on this boot.
        let dt = unsafe {
            device_tree_blob::DeviceTreeBlob::from_pointer(crate::arch::mmu::phys_to_virt(
                ptr as u64,
            ) as *const u8)
        }
        .expect("device tree is unreadable");
        let ctx = machine_discovery::plic::PlicContexts::from_device_tree(&dt)
            .expect("the PLIC wiring parses");

        for hart in crate::smp::online_cpus() {
            let parsed = ctx
                .s_context(hart)
                .expect("an online hart has an S context in the tree");
            assert_eq!(
                parsed,
                s_context_of(hart),
                "hart {hart}: the live table does not hold the tree's answer",
            );
        }
    }

    /// **This hart's interrupt file delivers under the AIA.** A hart that skipped
    /// [`initialize_this_cpu`]'s opening would take no message, and a vector given to it would be
    /// lost silently. A hart's CSRs are readable only on that hart, so this checks the one it runs
    /// on; the other harts open theirs by the same call.
    ///
    /// Falsification: attested 2026-12-03. With `NIFE_AIA=1` and `imsic::open_this_hart` writing
    /// 0 to `eidelivery`, it fails: eidelivery is off.
    #[test_case]
    fn this_harts_interrupt_file_delivers_under_the_aia() {
        if !is_aia() {
            crate::testing::skip!("a PLIC machine: no interrupt file");
        }
        let was_enabled = crate::arch::interrupts::disable();
        let delivering = super::super::imsic::is_delivering();
        crate::arch::interrupts::restore(was_enabled);
        assert!(delivering, "eidelivery is off on hart {}", crate::cpu::id());
    }

    /// **A message vector is above the wired sources, routable, and addressed to a hart's file.**
    /// A vector equal to a wired source would wake that source's driver for the function's
    /// message, one at or past the route table's bound would be dropped as spurious, and a message
    /// written anywhere but an interrupt file's first word would be lost. A function brought up
    /// again keeps its vector, and another's differs. Takes two identities for requesters no
    /// function has, and puts them back.
    ///
    /// Falsification: attested 2026-12-03. With `NIFE_AIA=1` and `alloc_msi_vector`'s band starting
    /// at the highest wired source itself, it fails: vector 96 is a wired source's number.
    #[test_case]
    fn message_vectors_are_above_the_wired_sources_and_routable() {
        if !is_aia() {
            assert!(
                alloc_msi_vector(NO_FUNCTION).is_none(),
                "a PLIC machine has no vectors"
            );
            return;
        }
        let Some((identity, target)) = alloc_msi_vector(NO_FUNCTION) else {
            crate::testing::skip!("the message identities are all taken");
        };
        assert_eq!(
            alloc_msi_vector(NO_FUNCTION),
            Some((identity, target)),
            "a function brought up again was handed another vector"
        );
        if let Some((other, _)) = alloc_msi_vector(NO_FUNCTION + 1) {
            assert_ne!(other, identity, "two functions were handed one vector");
        }
        assert!(
            identity > highest_wired_source(),
            "vector {identity} is a wired source's number",
        );
        assert!(
            identity < ROUTABLE_IDENTITIES && identity <= AIA_IDENTITIES.load(Ordering::Relaxed),
            "vector {identity} is past the route table or the interrupt file"
        );
        assert_eq!(
            target.data, identity,
            "the message data is not the identity"
        );
        let files = crate::memory::advanced_interrupt_architecture()
            .expect("an AIA machine")
            .interrupt_files;
        if crate::arch::iommu::remaps_messages() {
            assert_eq!(
                target.message_address,
                crate::arch::iommu::msi_window_page(identity),
                "a remapped message is not sent to its identity's window page"
            );
        } else {
            assert!(
                (0..machine_discovery::advanced_interrupt_architecture::MAXIMUM_HARTS).any(
                    |hart| files.message_physical_address(hart) == Some(target.message_address)
                ),
                "the message address {:#x} is no hart's interrupt file",
                target.message_address,
            );
        }
        forget_no_functions();
    }

    /// Bus 0x7f, on which the test machine has no function, and still inside the IOMMU's device
    /// directory, which ends at 0x8000: where the IOMMU remaps messages, a vector is granted only to
    /// a requester the directory can hold. The tests take at most 255 ids from here.
    const NO_FUNCTION: u32 = 0x7f00;

    /// Free every vector a test took for a requester no function has, and its MSI page table entry.
    fn forget_no_functions() {
        for (identity, grant) in MSI_GRANTS.lock().iter_mut().enumerate() {
            if let Some(taken) = grant.filter(|grant| grant.requester_id >= NO_FUNCTION) {
                crate::arch::iommu::revoke_message(taken.requester_id, identity as u32);
                *grant = None;
            }
        }
    }

    /// **A spent table hands on only a vector whose driver has gone.** The requester's own comes
    /// first, then a free one, so a function that restarts keeps its vector while there is another;
    /// then one that had a driver and has no route. One with a route has a driver, and one that
    /// never had a driver is waiting for its first; neither is taken, and nothing is outside the
    /// band.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by milestone/1065-aia-bugs.
    ///
    /// Falsification: attested 2026-12-03. With `NIFE_AIA=1` and `choose_identity` taking a vector
    /// whatever its route, it hands on the routed 2 rather than 4.
    #[test_case]
    fn a_spent_table_hands_on_only_a_vector_whose_driver_has_gone() {
        const fn grant(requester_id: u32, had_owner: bool) -> Option<MsiGrant> {
            Some(MsiGrant {
                requester_id,
                target: crate::pci::MsiTarget {
                    message_address: 0,
                    data: 0,
                },
                had_owner,
            })
        }
        let is_routed = |identity| identity == 2;
        let mut grants = [
            grant(9, true), // outside the band
            grant(1, false),
            grant(2, true), // routed
            None,
            grant(4, true),
            grant(5, true),
            None, // outside the band
        ];
        let choose = |grants: &[_], requester| choose_identity(grants, 1..6, requester, &is_routed);
        for identity in [1, 2, 4, 5] {
            assert_eq!(
                choose(&grants, identity),
                Some(Choice::Held(identity)),
                "a function was not handed the vector it holds"
            );
        }
        assert_eq!(
            choose(&grants, 9),
            Some(Choice::Free(3)),
            "the free vector was not taken before one that had a driver, or a grant outside the \
             band was found"
        );
        grants[3] = grant(3, false);
        assert_eq!(choose(&grants, 9), Some(Choice::OwnerGone(4)));
        grants[4] = grant(9, false);
        assert_eq!(choose(&grants, 10), Some(Choice::OwnerGone(5)));
        grants[5] = grant(10, false);
        assert_eq!(
            choose(&grants, 11),
            None,
            "a vector with a driver, or waiting for one, was taken"
        );
    }

    /// **A vector is handed back when its driver goes, with the table spent.** Takes every identity
    /// left for requesters no function has, gives one a route and a driver, and checks that the
    /// next requester is refused while the driver is there and handed that one vector once it has
    /// gone; that the first function can then no longer bind it, its new holder can, and while that
    /// route stands nobody else is handed it.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by milestone/1065-aia-bugs.
    ///
    /// Falsification: attested 2026-12-03. With `NIFE_AIA=1`: with `choose_identity` taking a
    /// vector whatever its route, a vector with a driver is handed on; with `confirm_route` never
    /// recording an owner, the vector whose driver had gone is not; with the `Held` arm of
    /// `alloc_msi_vector` leaving `had_owner` set, the restarting function loses its vector.
    #[test_case]
    fn a_vector_is_handed_back_when_its_driver_goes() {
        static LEAVE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
        if !is_aia() {
            crate::testing::skip!("a PLIC machine: no message vectors");
        }
        // The first of these may take a vector a real driver left behind; what this test counts
        // starts after them.
        let mut taken = 0;
        while alloc_msi_vector(NO_FUNCTION + taken).is_some() {
            taken += 1;
            assert!(taken < ROUTABLE_IDENTITIES, "the table never ran out");
        }
        assert!(taken >= 2, "fewer than two identities were left to take");
        let first = NO_FUNCTION;
        let late = NO_FUNCTION + taken;
        let (identity, _) = alloc_msi_vector(first).expect("the first requester holds a vector");

        let region = crate::memory_region::create(1).expect("no region for a test rendezvous");
        let ep = crate::sched::create_rendezvous_from(region).expect("no rendezvous");
        crate::sched::bind_interrupt(identity, ep).expect("a fresh vector has no route");
        assert_eq!(confirm_route(identity, Some(first)), Ok(()));
        LEAVE.store(false, Ordering::SeqCst);
        let driver = crate::sched::spawn(|| {
            while !LEAVE.load(Ordering::SeqCst) {
                crate::sched::yield_now();
            }
        })
        .expect("spawn failed");
        let owned = crate::sched::own_interrupt_line(identity, ep, driver);
        let while_there = alloc_msi_vector(late);
        LEAVE.store(true, Ordering::SeqCst);
        assert!(owned, "the driver could not own its vector");
        assert_eq!(while_there, None, "a vector with a driver was handed on");
        let deadline = crate::arch::timer::now() + 2 * crate::arch::timer::frequency();
        while crate::sched::interrupt_route(identity).is_some() {
            assert!(
                crate::arch::timer::now() < deadline,
                "the driver left and its route stayed"
            );
            crate::sched::yield_now();
        }
        assert_eq!(
            alloc_msi_vector(late).map(|(identity, _)| identity),
            Some(identity),
            "the one vector whose driver had gone was not handed on"
        );
        assert!(
            confirm_route(identity, Some(first)).is_err(),
            "the function that lost its vector could still bind it"
        );
        crate::sched::bind_interrupt(identity, ep).expect("the vector has no route");
        assert_eq!(confirm_route(identity, Some(late)), Ok(()));
        assert_eq!(
            alloc_msi_vector(late + 1),
            None,
            "a vector with a route was handed on"
        );
        crate::sched::unbind_interrupt(identity, ep);
        assert_eq!(
            crate::sched::interrupt_route(identity),
            None,
            "the route was not taken back"
        );
        // Asked for again, a vector whose driver has gone waits for its function's next driver.
        assert_eq!(
            alloc_msi_vector(late).map(|(identity, _)| identity),
            Some(identity)
        );
        assert_eq!(
            alloc_msi_vector(late + 1),
            None,
            "a restarting function's vector was handed on before its bind"
        );
        forget_no_functions();
        crate::sched::reclaim_region(region).expect("test region would not reclaim");
    }

    /// **A wired device is bound only to a source that can be armed.** The console's source can;
    /// 0, a message vector and a number past the route table cannot, and the last is refused before
    /// it reaches the table. `enable` of a refused source arms nothing.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by milestone/1065-aia-bugs.
    ///
    /// Falsification: attested 2026-12-03. With `NIFE_AIA=1`: with `confirm_route` accepting every
    /// wired source, source 0 is accepted; with `enable_identity` refusing none, `aplic::arm`
    /// asserts on source 0.
    #[test_case]
    fn a_wired_source_that_cannot_be_armed_is_refused() {
        if !is_aia() {
            crate::testing::skip!("a PLIC machine: no limit but the PLIC's");
        }
        let console = crate::user::uart_interrupt_number_and_source().0;
        assert_eq!(confirm_route(console, None), Ok(()));
        for source in [0, highest_wired_source() + 1, last_identity() + 1, 1023] {
            assert!(
                confirm_route(source, None).is_err(),
                "wired source {source} was accepted"
            );
            enable(source);
            assert_eq!(
                APLIC_ARMED
                    .get(source as usize / 64)
                    .map_or(0, |word| word.load(Ordering::Relaxed)
                        & (1 << (source % 64))),
                0,
                "source {source} was armed"
            );
        }
        let region = crate::memory_region::create(1).expect("no region for a test rendezvous");
        let ep = crate::sched::create_rendezvous_from(region).expect("no rendezvous");
        for source in [highest_wired_source() + 1, last_identity() + 1, 1023] {
            let was = crate::sched::interrupt_route(source);
            assert!(
                !crate::user::route_interrupt_or_report(source, ep, "a refused source", None),
                "wired source {source} was bound"
            );
            assert_eq!(
                crate::sched::interrupt_route(source),
                was,
                "a refused route stayed"
            );
        }
        crate::sched::reclaim_region(region).expect("test region would not reclaim");
    }

    /// Whether `identity` pends on this hart within a bounded wait: the message follows the
    /// request's completion, possibly on another host thread, so one read could miss a message
    /// that lands, and an absence is believed only after the whole wait. Interrupts masked.
    fn pends_within_wait(identity: u32) -> bool {
        (0..200_000).any(|_| {
            core::hint::spin_loop();
            super::super::imsic::is_pending(identity)
        })
    }

    /// The fault the IOMMU recorded for requester `rid`, polled a bounded while.
    fn fault_for(rid: u32) -> Option<crate::iommu::Fault> {
        for _ in 0..200_000 {
            match crate::iommu::take_fault() {
                Some(fault) if fault.rid == rid => return Some(fault),
                Some(_) => {}
                None => core::hint::spin_loop(),
            }
        }
        None
    }

    /// One MSI-X table entry's address and data, read or written as the device sees them.
    fn read_message(entry: u64) -> (u64, u32) {
        // SAFETY: `entry` is an MSI-X table entry inside a placed BAR, which the direct map covers
        // device-typed; the first three words are its address and data.
        unsafe {
            let p = crate::arch::mmu::phys_to_virt(entry) as *const u32;
            (
                u64::from(core::ptr::read_volatile(p))
                    | u64::from(core::ptr::read_volatile(p.add(1))) << 32,
                core::ptr::read_volatile(p.add(2)),
            )
        }
    }
    fn write_message(entry: u64, address: u64, data: u32) {
        // SAFETY: as `read_message`.
        unsafe {
            let p = crate::arch::mmu::phys_to_virt(entry) as *mut u32;
            core::ptr::write_volatile(p, address as u32);
            core::ptr::write_volatile(p.add(1), (address >> 32) as u32);
            core::ptr::write_volatile(p.add(2), data);
        }
    }

    /// The IOMMU's cause for a message to a window page whose MSI page table entry is not valid
    /// (RISC-V IOMMU 1.0.1, "Fault/Event-Reporting": "MSI PTE not valid").
    const FAULT_MSI_ENTRY_NOT_VALID: u32 = 262;

    /// **A confined function raises only its own identity, whatever it writes** (milestone 1068
    /// (the kernel turns interrupt remapping on where an IOMMU offers it) step 5, in the shape of
    /// the confinement tests of milestone 202 (every confinement test is a ritual until somebody
    /// breaks the confinement)). The forger is the PCI disk; the victim is an identity granted to
    /// a requester on an empty bus. The test plays the component that holds the forger's MSI-X
    /// table page, which is what a userspace bus server holds.
    ///
    /// With interrupts masked, so this hart's interrupt file is the witness, it shows three things
    /// in order. The forger's own message raises its own identity, so the request really sends a
    /// message. The victim's identity written as data to the forger's own window page raises the
    /// forger's identity again and not the victim's: the MSI page table entry, not the data,
    /// names the identity. And a message to the victim's window page raises nothing, and the IOMMU
    /// records cause 262 for the forger, whose table has no valid entry there. The forger's entry
    /// is aimed at this hart for the test and put back after.
    ///
    /// Falsification: replayable `kernel/falsifications/arch.riscv64.interrupt_controller.tests.a_confined_function_raises_only_its_own_identity.patch`
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
    #[test_case]
    fn a_confined_function_raises_only_its_own_identity() {
        use crate::arch::iommu::{grant_message, message_notice, msi_window_page, remaps_messages};
        if !remaps_messages() {
            crate::testing::skip!("no IOMMU remaps messages on this machine");
        }
        let Some(forger) = crate::pci::find_block_device_n(0) else {
            crate::testing::skip!("no PCI disk to forge with");
        };
        let Some((victim, _)) = alloc_msi_vector(NO_FUNCTION) else {
            crate::testing::skip!("the message identities are all taken");
        };
        assert_ne!(
            victim, forger.intid,
            "the victim was granted the forger's identity"
        );
        let notice = message_notice(forger.rid, forger.intid)
            .expect("the disk's identity has no MSI page table entry");
        let files = crate::memory::advanced_interrupt_architecture()
            .expect("a machine that remaps messages has an AIA")
            .interrupt_files;

        let dma = crate::memory::alloc_zeroed()
            .expect("no DMA frame")
            .physical_address();
        let id = crate::virtual_io::register(
            crate::virtual_io::Transport::pci(&forger),
            dma,
            page_frames::FRAME_BYTES,
            Some(forger.rid),
        )
        .expect("the IOMMU refused the PCI disk");
        // Read once the transport is up, which is when the disk's MSI-X entry is written.
        let entry = crate::pci::msix_table_entry(forger.bus_device_function)
            .expect("the PCI disk has MSI-X");
        let (own_address, own_data) = read_message(entry);
        assert_eq!(
            (own_address, own_data),
            (msi_window_page(forger.intid), forger.intid),
            "the disk's MSI-X entry is not its own window page and identity"
        );
        let was = crate::arch::interrupts::disable();
        let here = files
            .message_physical_address(crate::cpu::id())
            .expect("this hart has an interrupt file");
        grant_message(forger.rid, forger.intid, here)
            .expect("the disk's identity could not be aimed at this hart");
        while crate::iommu::take_fault().is_some() {}
        let imsic_clear = super::super::imsic::clear_pending;
        imsic_clear(forger.intid);
        imsic_clear(victim);

        assert!(
            crate::virtual_io::provoke_completion(id),
            "the PCI disk did not complete"
        );
        let own = pends_within_wait(forger.intid);
        imsic_clear(forger.intid);

        write_message(entry, own_address, victim);
        assert!(
            crate::virtual_io::provoke_completion(id),
            "the PCI disk did not complete"
        );
        let data_forged_victim = pends_within_wait(victim);
        let data_forged_own = pends_within_wait(forger.intid);
        imsic_clear(forger.intid);
        imsic_clear(victim);

        write_message(entry, msi_window_page(victim), victim);
        assert!(
            crate::virtual_io::provoke_completion(id),
            "the PCI disk did not complete"
        );
        let page_forged_victim = pends_within_wait(victim);
        let fault = fault_for(forger.rid);

        write_message(entry, own_address, own_data);
        grant_message(forger.rid, forger.intid, notice)
            .expect("the disk's identity could not be put back");
        while crate::iommu::take_fault().is_some() {}
        imsic_clear(forger.intid);
        imsic_clear(victim);
        crate::arch::interrupts::restore(was);
        crate::virtual_io::unregister(id);
        crate::memory::free(page_frames::PageFrame::from_physical_address(dma));
        forget_no_functions();

        judge_forgeries(
            &Forgeries {
                own,
                data_forged_victim,
                data_forged_own,
                page_forged_victim,
                fault,
            },
            forger.intid,
            victim,
        );
    }

    /// What a confined function's three messages raised: its own message, the victim's identity
    /// written as data to its own window page, and a message to the victim's window page.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
    struct Forgeries {
        own: bool,
        data_forged_victim: bool,
        data_forged_own: bool,
        page_forged_victim: bool,
        fault: Option<crate::iommu::Fault>,
    }

    /// Judges the three messages once the machine is put back, so a failed assertion leaves no
    /// identity aimed at the test's hart.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
    fn judge_forgeries(seen: &Forgeries, forger: u32, victim: u32) {
        let Forgeries {
            own,
            data_forged_victim,
            data_forged_own,
            page_forged_victim,
            fault,
        } = seen;
        assert!(
            *own,
            "the disk's own message did not raise its own identity {}: the request sends no \
             message, and the refusals below would prove nothing",
            forger,
        );
        assert!(
            !*data_forged_victim,
            "the disk raised identity {victim}, granted to another requester, by writing it as \
             data to its own window page: the MSI page table does not confine it"
        );
        assert!(
            *data_forged_own,
            "the disk's message carrying another identity as data did not raise its own identity \
             {}",
            forger,
        );
        assert!(
            !*page_forged_victim,
            "the disk raised identity {victim} by writing to that identity's window page"
        );
        let fault = fault
            .as_ref()
            .expect("the IOMMU recorded no fault for the message to another's page");
        assert_eq!(
            fault.code, FAULT_MSI_ENTRY_NOT_VALID,
            "the message to another's page faulted for another reason"
        );
    }
}
