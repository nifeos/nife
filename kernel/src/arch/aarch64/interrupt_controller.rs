//! The interrupt controller, aarch64: the GIC.
//!
//! The arch side of the portable `arch::interrupt_controller` surface, so no caller names
//! `drivers::gic`. It holds
//! both GIC versions: a GICv2 is `drivers/gic.rs`; a GICv3 is `drivers/gicv3.rs` plus
//! `gic_cpu_interface.rs`. [`initialize`] takes the version from the device tree and confirms it
//! with the hardware before any configuration write. The RISC-V twin is the PLIC. See
//! nifeos/record:notes/aarch64-port.md, "Which GIC, and where its lines go".
//!
//! Name: ratified 2026-10-27 (#2797). `interrupts` already names the masking module, so this one names the controller.

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

use machine_discovery::gic::Gic;
use memory_address_kinds::PhysicalMemoryAddress;

use super::gic_cpu_interface;
use crate::drivers::{gic, gicv3, interrupt_translation_service};

/// Which GIC this machine has: 0 before [`initialize`], then 2 or 3.
static VERSION: AtomicU8 = AtomicU8::new(0);

/// Whether each core's CPU interface is up ([`initialize_this_cpu`] has run on it), so that a
/// reschedule interrupt sent to it is signaled to the core.
static INTERFACE_UP: [AtomicBool; crate::cpu::MAXIMUM_CPUS] =
    [const { AtomicBool::new(false) }; crate::cpu::MAXIMUM_CPUS];

/// The priority every interrupt this kernel takes is given or above: the GICv3 driver's
/// `ENABLED_PRIORITY`, the GICv2 driver's timer priority, and `0x00` for a GICv2 SGI, which keeps
/// its reset value. A running priority above it (numerically) means no interrupt is active.
const HIGHEST_RUNNING_PRIORITY_IN_A_HANDLER: u8 = gicv3::ENABLED_PRIORITY;

/// The GICv3 driver keeps one redistributor per slot, and the slot is the logical core id, so the
/// kernel's core count must fit its table. Rung one of the ladder: a mismatch is a build failure.
const _: () = assert!(crate::cpu::MAXIMUM_CPUS <= gicv3::SLOTS);

/// A version-3 machine? One byte, read on every dispatch below.
#[inline(always)]
fn is_v3() -> bool {
    VERSION.load(Ordering::Relaxed) == 3
}

/// **The interrupt returned by [`acknowledge`] when there is nothing to take.** Do nothing with
/// it, and in particular do not call [`end_of_interrupt`].
pub(crate) const SPURIOUS: u32 = gic::SPURIOUS;

/// A core's `MPIDR_EL1` affinity, from the roster `smp.rs` read out of the device tree. The logical
/// id IS the Aff0 value on every machine this kernel seats (`smp::read_cpu_list` seats by hardware
/// id and refuses Aff1-bearing cores), so the fallback is exact rather than a guess, and it covers
/// the boot core's first calls, which run before the roster exists.
fn affinity_of(cpu: usize) -> u64 {
    crate::smp::hwid(cpu).unwrap_or(cpu as u64)
}

/// Per-INTID target core, or [`UNASSIGNED`] until the first `enable` chooses one. A device line's
/// target must be **stable** across re-enables: the interrupt handler masks the line when it fires,
/// and
/// the driver's ACKNOWLEDGE re-enables it (this file's `enable`), so if we re-rolled the target on every
/// ACKNOWLEDGE the line would hop cores on every completion. Assign once, then reuse.
const UNASSIGNED: u8 = 0xff;
#[doc(alias = "irq")]
static INTERRUPT_TARGET: [AtomicU8; 256] = [const { AtomicU8::new(UNASSIGNED) }; 256];

/// Round-robin cursor for spreading SPI lines over the online cores. Consecutive device lines get
/// consecutive cores regardless of their INTID values, which `intid % ncpus` would not guarantee
/// (three virtio devices at INTIDs 48, 52, 56 would all land on core 0 under mod-4).
#[doc(alias = "irq")]
static NEXT_INTERRUPT_CPU: AtomicUsize = AtomicUsize::new(0);

/// The core an SPI should target: its stable assignment if it has one, otherwise the next core in
/// the round-robin, recorded so every later re-enable of this line reuses it. Bounded to the cores
/// that are actually online (each has its GIC CPU interface up), so we never target a core that
/// would never take the interrupt.
fn target_cpu(intid: u32) -> usize {
    let slot = &INTERRUPT_TARGET[intid as usize];
    let existing = slot.load(Ordering::Relaxed);
    if existing != UNASSIGNED {
        return existing as usize;
    }
    // The k-th online core, not index k: the online set need not be contiguous from zero, and a
    // line routed to a parked core pends forever.
    let chosen = crate::smp::nth_online(NEXT_INTERRUPT_CPU.fetch_add(1, Ordering::Relaxed));
    // First writer wins, so a racing second enable of the same line agrees on the target.
    match slot.compare_exchange(
        UNASSIGNED,
        chosen as u8,
        Ordering::Relaxed,
        Ordering::Relaxed,
    ) {
        Ok(_) => chosen,
        Err(other) => other as usize,
    }
}

/// Re-enable (unmask) an interrupt source at the controller.
///
/// Called by the `Interrupt` capability's ACKNOWLEDGE once a userspace driver has serviced its device
/// (seL4's
/// `IRQHandler` protocol), and by the timer on each core. An SPI goes to its [`target_cpu`]; an SGI
/// or a PPI (INTID below 32) is enabled on the calling core and takes no target.
pub fn enable(intid: u32) {
    if interrupt_translation_service::is_locality_specific_peripheral_interrupt(intid) {
        interrupt_translation_service::set_enabled(intid, true);
        return;
    }
    let target = if intid < 32 { 0 } else { target_cpu(intid) };
    if is_v3() {
        gicv3::enable(
            crate::cpu::id(),
            intid,
            affinity_of(target) & 0xff_00ff_ffff,
        );
    } else {
        gic::enable(intid, target);
    }
}

/// Mask an interrupt source at the controller: the interrupt handler's first act for a line routed
/// to a
/// userspace driver, undone by [`enable`] when the driver ACKs. A PPI is masked on the calling
/// core.
pub(crate) fn disable(intid: u32) {
    if interrupt_translation_service::is_locality_specific_peripheral_interrupt(intid) {
        interrupt_translation_service::set_enabled(intid, false);
        return;
    }
    if is_v3() {
        gicv3::disable(crate::cpu::id(), intid);
    } else {
        gic::disable(intid);
    }
}

/// **Is shared peripheral interrupt `intid` enabled at the distributor?** Tests only.
#[cfg(test)]
pub(crate) fn is_enabled(intid: u32) -> bool {
    if is_v3() {
        gicv3::is_enabled(intid)
    } else {
        gic::is_enabled(intid)
    }
}

/// **The INTID of this core's highest-priority pending interrupt, not taken.** Tests only, and
/// only on a GICv3, whose `ICC_HPPIR1_EL1` it reads: with interrupts masked, the witness that a
/// message reached this core.
#[cfg(test)]
pub(crate) fn highest_pending() -> u32 {
    assert!(
        is_v3(),
        "highest_pending reads a GICv3 CPU interface register"
    );
    gic_cpu_interface::highest_pending()
}

/// **Take the interrupt.** Acknowledging has a side effect, so exactly once per interrupt. Returns
/// [`SPURIOUS`] when there is nothing to take; on a GICv3 all four special INTIDs (1020-1023) are
/// folded into it, because none of them is an interrupt this kernel can complete. An LPI (8192 and
/// up) is returned as itself.
#[inline(always)]
pub(crate) fn acknowledge() -> u32 {
    if is_v3() {
        let intid = gic_cpu_interface::acknowledge();
        if (gicv3::SPECIAL_FIRST..=gicv3::SPECIAL_LAST).contains(&intid) {
            SPURIOUS
        } else {
            intid
        }
    } else {
        gic::acknowledge()
    }
}

/// "Finished with this one." Until this is written the controller delivers nothing of equal or
/// lower priority to this core.
#[inline(always)]
pub(crate) fn end_of_interrupt(intid: u32) {
    if is_v3() {
        gic_cpu_interface::end_of_interrupt(intid);
    } else {
        gic::end_of_interrupt(intid);
    }
}

/// Raise software-generated interrupt `intid` (0-15) on `target_cpu`. The reschedule IPI is one
/// ([`send_reschedule`]); the tests raise others to prove an interrupt becomes a message.
pub fn send_sgi(intid: u32, target_cpu: usize) {
    if is_v3() {
        gic_cpu_interface::send_sgi(intid, affinity_of(target_cpu));
    } else {
        gic::send_sgi(intid, target_cpu);
    }
}

/// **Reserve a vector a PCI function may deliver an MSI-X message on**, the arch contract's
/// milestone-215 name: on a GICv3 with an ITS, the function's own LPI, the same each time it asks.
/// `None` without an ITS ([`is_msi_routed`]), where a PCI function raises INTx through the swizzle
/// (`machine_discovery::pci_host_bridge::intx_interrupt_number`) onto
/// `mmu::PCI_INTERRUPT_NUMBER_BASE`; and once the ITS has no more to give, where the function is
/// refused. See nifeos/record:design/roadmap/1065, step 2.
pub(crate) fn alloc_msi_vector(requester_id: u32) -> Option<(u32, crate::pci::MsiTarget)> {
    interrupt_translation_service::allocate(requester_id)
}

/// **Do PCI functions interrupt by message on this machine?** Where a GICv3's ITS is up; a GICv2,
/// and QEMU under HVF, route INTx.
///
/// Name: provisional, minted 2026-12-04 (UTC) by milestone/1065-aarch64-its-msi.
pub fn is_msi_routed() -> bool {
    interrupt_translation_service::is_active()
}

/// Where LPI `intid`'s route sits in the second half of the route table
/// (`sched::interrupt_route`), or `None` when it is no LPI the ITS can hand out.
///
/// Name: provisional, minted 2026-12-04 (UTC) by milestone/1065-aarch64-its-msi.
#[inline(always)]
pub(crate) fn message_route_index(intid: u32) -> Option<usize> {
    let index = intid
        .checked_sub(interrupt_translation_service::FIRST_LOCALITY_SPECIFIC_PERIPHERAL_INTERRUPT)?
        as usize;
    (index < MESSAGE_ROUTES).then_some(index)
}

/// How many LPIs can be routed to a driver: every one the ITS can hand out.
///
/// Name: provisional, minted 2026-12-04 (UTC) by milestone/1065-aarch64-its-msi.
pub const MESSAGE_ROUTES: usize = interrupt_translation_service::DEVICES;

/// **How many interrupts a device line delivered at bring-up**, which on this port is none: no
/// device here can be made to interrupt without input or an attached disk, so bring-up proves no
/// device line through the GIC, and `self_test`'s `device_interrupt` check reports itself absent.
/// `x86_64`
/// proves the PIT's. A device line on this port is proved where one exists: the user-level input
/// driver at the hand-over, and the `block_device` check's driver when a disk is attached.
#[cfg_attr(
    any(test, feature = "system_tests", feature = "bench"),
    allow(dead_code)
)] // self_test reads it
pub(crate) fn device_line_interrupts() -> Option<u64> {
    None
}

/// Bring the interrupt controller up on the boot core. Called once, from the shared
/// `initialize_interrupts`.
///
/// The device tree names the GIC (`memory::gic_regions`), the hardware confirms it
/// (`Gic::confirm`), and only then is the matching driver brought up.
///
/// # Panics
/// With no GIC in the tree, or with one the hardware contradicts.
///
/// Name: provisional. Spelled out under the `init` ruling of 2026-10-26 (UTC), in
/// nifeos/record:design/naming/acronyms-and-abbreviations.md.
pub fn initialize() {
    let found = crate::memory::gic_regions().expect("no interrupt controller in the DTB");
    let gicd =
        crate::arch::mmu::phys_to_virt(PhysicalMemoryAddress::new(found.distributor().start()))
            .get();
    let second = found.second_region();
    let second_virt =
        crate::arch::mmu::phys_to_virt(PhysicalMemoryAddress::new(second.start())).get();

    // `mmu::initialize` mapped both blocks as device memory at their device-tree length.
    let identification = match found {
        // SAFETY: a mapped block at least as large as a GICv2 CPU interface, per the tree.
        Gic::V2 { .. } => unsafe { gic::identification(second_virt) },
        // SAFETY: a mapped 64 KiB distributor, per the tree.
        Gic::V3 { .. } => unsafe { gicv3::identification(gicd) },
    };
    if let Err(mismatch) = found.confirm(identification) {
        panic!(
            "the device tree names a GICv{} and the hardware reports revision {} (identification \
             register {identification:#x}). Driving it anyway is how a kernel boots and takes no \
             interrupts (milestone 222); stopping instead",
            mismatch.claimed, mismatch.field,
        );
    }

    match found {
        Gic::V2 { .. } => {
            VERSION.store(2, Ordering::Relaxed);
            // SAFETY: the tree named a GICv2 here, the hardware confirmed it, and both blocks are
            // mapped device memory that nothing else drives.
            unsafe { gic::initialize(gicd, second_virt) };
        }
        Gic::V3 { .. } => {
            VERSION.store(3, Ordering::Relaxed);
            // SAFETY: the tree named a GICv3 here, its distributor confirmed it, and the
            // distributor
            // and the whole redistributor region are mapped device memory that nothing else drives.
            unsafe { gicv3::initialize(gicd, second_virt, second.size_bytes()) };
            initialize_this_cpu();
            if let Some((its, _)) = crate::memory::interrupt_translation_service_region() {
                // SAFETY: the tree named an ITS here, `mmu::initialize` mapped its two frames as
                // device memory, and nothing else drives it.
                if let Err(why) = unsafe { interrupt_translation_service::initialize(its) } {
                    crate::println!(
                        "  its: not used ({why}); PCI functions keep their wired lines"
                    );
                }
            }
        }
    }
}

/// Per-core interrupt-controller setup, run by each core as it comes online. On a GICv2 the CPU
/// interface is banked MMIO; on a GICv3 the core finds and wakes its own redistributor, then turns
/// on
/// its system-register CPU interface. Either way every core enables its own.
pub(crate) fn initialize_this_cpu() {
    if is_v3() {
        gicv3::initialize_this_cpu(
            crate::cpu::id(),
            gic_cpu_interface::redistributor_affinity(),
        );
        gic_cpu_interface::initialize_this_cpu();
    } else {
        gic::initialize_this_cpu();
    }
    INTERFACE_UP[crate::cpu::id()].store(true, Ordering::Release);
}

/// **Whether a reschedule interrupt sent to this core now would end its `wfi`**, with interrupts
/// masked: for a lock waiter deciding whether to park (`lock_parking`).
///
/// A pending interrupt ends a `wfi` whatever `PSTATE.I` says (Arm DDI 0487 M.d, D1.7.2.1), but
/// the GIC signals one to the core only when its priority is higher than the running priority
/// (Arm IHI 0069H.b, section 4.8.5, for a GICv3; IHI 0048B, section 3.3.1, for a GICv2). Inside an
/// interrupt handler, before its end-of-interrupt, the running priority is that interrupt's, and a
/// reschedule SGI of equal priority would stay pending and never wake the core. So this answers
/// true only when the core's CPU interface is up and it serves no interrupt: a running priority
/// numerically above every priority the kernel gives. That is the idle priority, which reads `0xff`
/// with 8 priority bits and less with fewer, but always above `0x80`.
pub(crate) fn reschedule_reaches_this_core() -> bool {
    let cpu = crate::cpu::id();
    if !INTERFACE_UP[cpu].load(Ordering::Acquire) {
        return false;
    }
    let running = if is_v3() {
        gic_cpu_interface::running_priority()
    } else {
        gic::running_priority()
    };
    running > HIGHEST_RUNNING_PRIORITY_IN_A_HANDLER
}

/// Send a reschedule inter-processor interrupt to `target_cpu`. On aarch64 this is a software-
/// generated interrupt (SGI) on the reschedule vector; the target core's handler drains its inbox
/// and reschedules. See sched.rs and DECISIONS §11 (SMP).
pub(crate) fn send_reschedule(target_cpu: usize) {
    send_sgi(crate::sched::RESCHED_SGI, target_cpu);
}

/// **This machine's interrupt controller, for the machine description** (milestone 268).
///
/// The version is the one the tree named and `initialize` confirmed. A GICv3 has no CPU interface
/// address to print: it is system registers.
// The machine description and the boot self-test are the only callers, and both are
// `#[cfg(not(any(test, feature = "bench")))]`: a test boot exits through semihosting and a bench
// boot diverges into `bench::run`, so neither reads a bring-up transcript. Same treatment
// `memory::print_summary` already carries, and for the same reason.
#[cfg_attr(
    any(test, feature = "system_tests", feature = "bench"),
    allow(dead_code)
)]
pub(crate) fn print_summary() {
    match crate::memory::gic_regions() {
        Some(Gic::V2 {
            distributor,
            cpu_interface,
        }) => crate::println!(
            "  interrupts       : GICv2, distributor {:#018x}, cpu interface {:#018x}",
            distributor.start(),
            cpu_interface.start(),
        ),
        Some(Gic::V3 {
            distributor,
            redistributors,
        }) => crate::println!(
            "  interrupts       : GICv3, distributor {:#018x}, redistributors {:#018x}, cpu \
             interface in system registers",
            distributor.start(),
            redistributors.start(),
        ),
        None => {
            crate::println!("  interrupts       : none (this machine's device tree names no GIC)");
        }
    }
}

#[cfg(test)]
mod tests {
    //! Milestone 227's two claims about the interrupt controller, on whichever GIC the runner gave
    //! this boot. The suite runs them on a GICv2 by default and on a GICv3 with `NIFE_GIC=3` or
    //! under HVF, so the same assertions hold both drivers to the same contract.

    use core::sync::atomic::Ordering;

    use crate::arch::timer;
    use crate::cpu::MAXIMUM_CPUS;

    /// **Every online core takes its own timer interrupts.**
    ///
    /// A GICv3 redistributor is per core, and a core that found the wrong frame loses its ticks
    /// while its neighbours keep theirs, so every online core is watched. The bound is liveness,
    /// not a rate: five seconds for a 100 Hz tick to move at all.
    #[test_case]
    fn every_online_cpu_takes_its_own_timer_ticks() {
        let before: [u64; MAXIMUM_CPUS] = core::array::from_fn(timer::ticks_on);
        let deadline = timer::now() + timer::frequency() * 5;
        loop {
            let silent = crate::smp::online_cpus().find(|&c| timer::ticks_on(c) <= before[c]);
            let Some(cpu) = silent else {
                return;
            };
            assert!(
                timer::now() < deadline,
                "core {cpu} took no timer interrupt in 5 s on a GICv{}: its CPU interface or \
                 (on a GICv3) its redistributor is not delivering",
                super::VERSION.load(Ordering::Relaxed),
            );
            core::hint::spin_loop();
        }
    }

    /// **The driver this boot runs is the one the device tree names**, so a runner that asked for
    /// a GICv3 is not quietly measured on a GICv2 (or the reverse). `initialize` refuses a tree the
    /// hardware contradicts; this holds the dispatch byte to the tree, which nothing else checks.
    #[test_case]
    fn the_driven_gic_is_the_one_the_tree_names() {
        let tree = crate::memory::gic_regions().expect("an aarch64 boot with no GIC in its tree");
        assert_eq!(super::VERSION.load(Ordering::Relaxed), tree.version());
    }

    /// **A line nobody enabled sits at the lowest priority** on a GICv3, shared and private alike,
    /// so the CPU interface's mask keeps it out. The architecture implements at least sixteen
    /// levels, so the low four bits may read as zero.
    #[test_case]
    fn a_line_nobody_enabled_has_the_lowest_priority() {
        if !super::is_v3() {
            return;
        }
        for priority in super::gicv3::never_enabled_priorities(crate::cpu::id()) {
            assert_eq!(priority & 0xf0, 0xf0, "read {priority:#04x}");
        }
    }
}
