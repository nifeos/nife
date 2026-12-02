//! The interrupt controller, RISC-V: the PLIC, or the AIA where the device tree names one.
//!
//! The arch side of the portable `arch::interrupt_controller` surface, the twin of aarch64's GIC
//! adapter, resolving to `drivers::plic`, or to `drivers::aplic` and this hart's IMSIC interrupt
//! file (`imsic`), so the driver names stay inside `arch/` (DECISIONS §4 (kernel shape)). The
//! choice is made once, at [`initialize`]: the AIA when the tree names its supervisor interrupt
//! files, else the PLIC. See nifeos/record:notes/riscv-port/traps.md.
//!
//! Under the AIA an interrupt number is an IMSIC identity. A wired source keeps its APLIC source
//! number; the numbers above the sources are the message vectors [`alloc_msi_vector`] hands out,
//! so a PCI function gets a vector of its own rather than a share of an INTx line.
//!
//! # BUGS
//!
//! - Under the AIA a message vector is never handed back, as on x86: [`alloc_msi_vector`] gives a
//!   function the vector it holds each time it is brought up, and no other function ever gets it.
//! - Under the AIA a wired source's identity is its number, so a source at or above the route
//!   table's bound (256), or past the interrupt file's identities, is never armed.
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

/// The APLIC's wired sources, 1 to this; 0 where the AIA has no APLIC.
static APLIC_SOURCES: AtomicU32 = AtomicU32::new(0);

/// **What one message identity was handed out for**: the requester id of the PCI function it
/// belongs to, and the message that raises it.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1065-riscv64-aia, after x86_64's.
#[derive(Clone, Copy)]
struct MsiGrant {
    requester_id: u32,
    target: pci_configuration_space::MsiTarget,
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
    if intid == 0 || intid > APLIC_SOURCES.load(Ordering::Relaxed) {
        return;
    }
    if intid > AIA_IDENTITIES.load(Ordering::Relaxed) || intid >= ROUTABLE_IDENTITIES {
        crate::println!(
            "  aplic: source {intid} is past the interrupt file or the route table; it stays off"
        );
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
/// and once the identities run out, when `kernel/src/pci.rs` refuses the function.
///
/// The message is edge-like, so `enable` and a driver's ACKNOWLEDGE have nothing to do for it.
/// Follows OpenBSD's `imsic_intr_establish_msi` (sys/arch/riscv64/dev/imsic.c), which also takes
/// the first free identity and names the file by the target hart; keeping it for the requester is
/// x86_64's `alloc_msi_vector`'s rule. See
/// nifeos/record:notes/riscv-port/traps.md.
pub(crate) fn alloc_msi_vector(
    requester_id: u32,
) -> Option<(u32, pci_configuration_space::MsiTarget)> {
    if !is_aia() {
        return None;
    }
    let files = crate::memory::advanced_interrupt_architecture()?.interrupt_files;
    let first = APLIC_SOURCES.load(Ordering::Relaxed) as usize + 1;
    // Identities run to the file's highest inclusive, and only those the route table holds.
    let end = AIA_IDENTITIES.load(Ordering::Relaxed) as usize + 1;
    let mut grants = MSI_GRANTS.lock();
    let held = grants.iter().enumerate().find_map(|(identity, grant)| {
        grant
            .filter(|grant| grant.requester_id == requester_id)
            .map(|grant| (identity as u32, grant.target))
    });
    if held.is_some() {
        return held;
    }
    let (identity, slot) = grants
        .iter_mut()
        .enumerate()
        .take(end)
        .skip(first)
        .find(|(_, grant)| grant.is_none())?;
    let hart = next_interrupt_hart();
    let Some(message_address) = files.message_physical_address(hart) else {
        drop(grants);
        crate::println!(
            "  msi: hart {hart} has no interrupt file; requester {requester_id:#06x} gets no vector"
        );
        return None;
    };
    let target = pci_configuration_space::MsiTarget {
        message_address,
        data: identity as u32,
    };
    *slot = Some(MsiGrant {
        requester_id,
        target,
    });
    Some((identity as u32, target))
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
                    super::mmu::phys_to_virt(aplic.region.start) as usize,
                    aplic.sources,
                );
            }
            APLIC_SOURCES.store(aplic.sources, Ordering::Relaxed);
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
            files.region.start,
            files.identities,
        );
        if let Some(aplic) = aia.platform_controller {
            crate::println!(
                "                     APLIC at {:#018x}, {} sources by message",
                aplic.region.start,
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
    /// function has, never handed back, so it does not reach the upper bound.
    #[test_case]
    fn message_vectors_are_above_the_wired_sources_and_routable() {
        // Past the 16 bits of a bus, device and function, so no function's vector is taken.
        const NO_FUNCTION: u32 = 1 << 16;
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
            identity > APLIC_SOURCES.load(Ordering::Relaxed),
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
        assert!(
            (0..machine_discovery::advanced_interrupt_architecture::MAXIMUM_HARTS)
                .any(|hart| files.message_physical_address(hart) == Some(target.message_address)),
            "the message address {:#x} is no hart's interrupt file",
            target.message_address,
        );
    }
}
