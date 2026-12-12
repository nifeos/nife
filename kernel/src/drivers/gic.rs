//! GICv2: the ARM Generic Interrupt Controller, a machine-wide distributor (GICD) and a banked
//! per-core CPU interface (GICC).
//!
//! Lower priority values are more urgent, and `GICC_PMR` delivers only a priority strictly less
//! than itself. See nifeos/record:notes/interrupts.md, "The GIC: the multiplexer in front of the CPU", and
//! nifeos/record:notes/interrupts/controller-drivers.md.
//!

//! GICv2 only: a GICv3 is `gicv3.rs` plus `arch/aarch64/gic_cpu_interface.rs`, and
//! `arch/aarch64/interrupt_controller.rs` picks one from the device tree and confirms it against
//! the hardware.
//!
//! # BUGS
//!
//! - [`send_sgi`] issues no barrier before the `SGIR` write, so the Device store is not ordered
//!   after the Normal stores the target core will read (the GICv3 path has the `dsb`). TCG does
//!   not model the reordering; argon, a GIC-400, would. The fix is one `dsb ishst` in
//!   `arch::interrupt_controller::send_sgi` ahead of the GICv2 call.

use core::sync::atomic::{AtomicU64, Ordering};

use crate::sync::{InterruptSafeMutualExclusionLock, rank};

// Register offsets and bits from the GIC architecture specification, version 2 (Arm IHI 0048B),
// chapter 4, under each register's own heading, and checked against
// OpenBSD's `sys/arch/arm64/dev/ampintc.c` (1.35).

// The distributor, one per machine.

/// `GICD_CTLR`: distributor control. Bit 0 enables forwarding to the CPU interfaces.
const GICD_CTLR: usize = 0x000;
const GICD_CTLR_ENABLE: u32 = 1 << 0;
/// `GICD_ISENABLERn`: set-enable, **one bit per interrupt**, 32 per register, write-one-to-set.
const GICD_ISENABLER: usize = 0x100;
/// `GICD_ICENABLERn`: clear-enable, the same layout, write-one-to-clear.
const GICD_ICENABLER: usize = 0x180;
/// `GICD_IPRIORITYRn`: priority, **one byte per interrupt**, byte-accessible.
const GICD_IPRIORITYR: usize = 0x400;
/// `GICD_ITARGETSRn`: the target cores of each SPI, one byte per interrupt, bit N for core N.
const GICD_ITARGETSR: usize = 0x800;
/// `GICD_SGIR`: raises a software-generated interrupt. Bits 3:0 the SGI, bits 23:16 the target
/// list, bit N for core N.
const GICD_SGIR: usize = 0xf00;
const GICD_SGIR_TARGET_SHIFT: u32 = 16;

// The CPU interface, banked: every core sees its own at the same address.

/// `GICC_CTLR`: CPU interface control. Bit 0 enables signaling to the core.
const GICC_CTLR: usize = 0x000;
const GICC_CTLR_ENABLE: u32 = 1 << 0;
/// `GICC_PMR`: priority mask. An interrupt is delivered only if its priority is **strictly less
/// than** this. Backwards from what you'd guess: `0xff` lets everything through.
const GICC_PMR: usize = 0x004;
/// `GICC_IAR`: reading it ACKNOWLEDGES an interrupt and says which one, in bits 9:0. **1023 means
/// spurious**: the GIC changed its mind between raising the line and us getting here (another
/// core took it, or it was masked). Read it, do nothing, do NOT signal end-of-interrupt.
const GICC_IAR: usize = 0x00c;
const GICC_IAR_INTID: u32 = 0x3ff;
/// `GICC_EOIR`: writing the same INTID back says "I'm done". Until you do, the GIC will not
/// deliver another interrupt of equal or lower priority.
const GICC_EOIR: usize = 0x010;
/// `GICC_RPR`: the running priority, bits 7:0: the priority of the highest-priority interrupt this
/// core has acknowledged and not yet ended, or the idle priority, `0xff`, when there is none (IHI
/// 0048B, section 4.4.6). Reading it has no side effect.
const GICC_RPR: usize = 0x014;
/// `GICC_IIDR`: identification. `ArchitectureVersion` (bits 19:16) is 2 on a GIC-400 and on QEMU's
/// model; a GICv3 redistributor frame answers zero here. Read once at boot.
const GICC_IIDR: usize = 0x0fc;

/// The lowest priority (highest value) that still gets through. `0xff` = everything.
const PRIORITY_MASK: u32 = 0xff;

/// The priority we give the timer. Anything below PMR is delivered; 0 is the most urgent.
const TIMER_PRIORITY: u8 = 0x80;

/// The GIC reported a spurious interrupt: do nothing, and do NOT signal EOI.
pub(crate) const SPURIOUS: u32 = 1023;

// Locks that guard struct fields in this file:
//     G    `GIC`

/// The two register blocks' virtual addresses, as `initialize`'s caller named them.
pub(crate) struct Gic {
    gicd: u64, // [G]
    gicc: u64, // [G]
}

static GIC: InterruptSafeMutualExclusionLock<Option<Gic>> =
    InterruptSafeMutualExclusionLock::new(rank::INTERRUPT_CONTROLLER, None);

/// The CPU interface's virtual address, as `GIC` holds it, for [`running_priority`], which is read
/// with `IPC_TABLES`' waiter spinning and so takes no lock. Zero until [`initialize`].
static CPU_INTERFACE: AtomicU64 = AtomicU64::new(0);

impl Gic {
    /// Write the distributor's 32-bit register at `offset`.
    fn distributor_write32(&self, offset: usize, value: u32) {
        // SAFETY: `initialize`'s caller promised a mapped GICv2 distributor (4 KiB) at `gicd`, and
        // every offset passed here is a register above, 4-byte aligned and inside the block.
        unsafe { core::ptr::write_volatile((self.gicd as usize + offset) as *mut u32, value) }
    }

    /// Write the distributor's byte register at `offset`.
    fn distributor_write8(&self, offset: usize, value: u8) {
        // SAFETY: as `distributor_write32`; `GICD_IPRIORITYRn` and `GICD_ITARGETSRn` are
        // byte-accessible, and their offsets stay below 0xc00.
        unsafe { core::ptr::write_volatile((self.gicd as usize + offset) as *mut u8, value) }
    }

    /// Read this core's CPU interface's 32-bit register at `offset`.
    fn cpu_read32(&self, offset: usize) -> u32 {
        // SAFETY: `initialize`'s caller promised a mapped GICv2 CPU interface at `gicc`, and every
        // offset passed here is a register above, 4-byte aligned and inside the block.
        unsafe { core::ptr::read_volatile((self.gicc as usize + offset) as *const u32) }
    }

    /// Write this core's CPU interface's 32-bit register at `offset`.
    fn cpu_write32(&self, offset: usize, value: u32) {
        // SAFETY: as `cpu_read32`.
        unsafe { core::ptr::write_volatile((self.gicc as usize + offset) as *mut u32, value) }
    }
}

/// `GICC_IIDR` at `gicc`, read before anything else is trusted: `arch::interrupt_controller` hands
/// it to
/// `machine_discovery::gic::Gic::confirm`, so a tree naming the wrong block fails at boot instead
/// of booting and taking nothing.
///
/// # Safety
/// `gicc` must be a mapped device-memory address with at least 256 bytes behind it.
pub(crate) unsafe fn identification(gicc: u64) -> u32 {
    // SAFETY: per this function's contract.
    unsafe { core::ptr::read_volatile((gicc as usize + GICC_IIDR) as *const u32) }
}

/// Bring the GIC up.
///
/// `gicd` and `gicc` are **virtual** addresses: the caller has mapped both as device memory.
///
/// # Safety
/// The two addresses must name a real GICv2, mapped and exclusively ours.
///
/// Name: provisional. Spelled out under the `init` ruling of 2026-10-26 (UTC), in
/// nifeos/record:design/naming/acronyms-and-abbreviations.md.
pub unsafe fn initialize(gicd: u64, gicc: u64) {
    let gic = Gic { gicd, gicc };

    // Distributor: on. This is machine-wide, so **only the boot core does it** (this function).
    gic.distributor_write32(GICD_CTLR, GICD_CTLR_ENABLE);

    *GIC.lock() = Some(gic);
    CPU_INTERFACE.store(gicc, Ordering::Release);

    // The boot core's own CPU interface. Every other core brings up its own via
    // `initialize_this_cpu`.
    initialize_this_cpu();
}

/// Bring up **this core's** GIC CPU interface. The distributor ([`initialize`]) is machine-wide and
/// done once; the CPU interface is banked per core (same MMIO address, different hardware behind
/// it), so each core must enable its own. Called by the boot core inside [`initialize`] and by
/// every secondary as it comes online (DECISIONS §11 (SMP: per-CPU run queues)).
pub(crate) fn initialize_this_cpu() {
    let guard = GIC.lock();
    let gic = guard
        .as_ref()
        .expect("gic::initialize_this_cpu before gic::initialize");

    // ORDER: the mask before the enable, or the interface goes live with the firmware's PMR,
    // often 0 ("deliver nothing") on a cold boot.
    gic.cpu_write32(GICC_PMR, PRIORITY_MASK);
    gic.cpu_write32(GICC_CTLR, GICC_CTLR_ENABLE);
}

/// **This core's running priority** (`GICC_RPR`): `0xff` when it is serving no interrupt, else
/// the priority of the one it serves. Takes no lock, so a lock waiter can ask it. `0xff` before
/// [`initialize`], when no interrupt can be active.
pub(crate) fn running_priority() -> u8 {
    let gicc = CPU_INTERFACE.load(Ordering::Acquire);
    if gicc == 0 {
        return 0xff;
    }
    // SAFETY: `initialize`'s caller promised a mapped GICv2 CPU interface at `gicc`; `GICC_RPR` is
    // a 4-byte aligned register inside it, and reading it changes nothing.
    let rpr = unsafe { core::ptr::read_volatile((gicc as usize + GICC_RPR) as *const u32) };
    (rpr & 0xff) as u8
}

/// Enable one interrupt source, give it a priority, and target it at `target_cpu`.
///
/// `target_cpu` is the core the distributor should deliver this SPI to (bit N of `ITARGETSR`). The
/// policy that chooses it (spreading device lines across cores so they do not all funnel through
/// core 0) lives one level up in `arch::interrupt_controller::enable`; this driver only writes the
/// register it is
/// told to, keeping the choice out of the GIC (DECISIONS §4: a driver reaches into no kernel
/// global, including the online-core count). PPIs and SGIs are per-core, so `target_cpu` is ignored
/// for them.
pub fn enable(intid: u32, target_cpu: usize) {
    let guard = GIC.lock();
    let gic = guard.as_ref().expect("gic::enable before gic::initialize");

    let reg = (intid / 32) as usize;
    let bit = intid % 32;
    gic.distributor_write32(GICD_ISENABLER + 4 * reg, 1 << bit);

    gic.distributor_write8(GICD_IPRIORITYR + intid as usize, TIMER_PRIORITY);

    // ITARGETSR (bit N = core N) means something only for SPIs; PPIs and SGIs are per-core.
    if intid >= 32 {
        gic.distributor_write8(GICD_ITARGETSR + intid as usize, 1 << target_cpu);
    }
}

/// Disable one interrupt source, at the distributor.
///
/// How a userspace driver's interrupt is masked the moment it fires, so a level-triggered line
/// cannot storm before the driver services it; its `Interrupt` capability's `ACKNOWLEDGE` re-enables it.
/// See
/// nifeos/record:notes/interrupts.md.
pub(crate) fn disable(intid: u32) {
    let guard = GIC.lock();
    let gic = guard.as_ref().expect("gic::disable before gic::initialize");

    // Write-1-to-clear; zero bits leave their neighbours alone.
    let reg = (intid / 32) as usize;
    let bit = intid % 32;
    gic.distributor_write32(GICD_ICENABLER + 4 * reg, 1 << bit);
}

/// **Is shared peripheral interrupt `intid` enabled at the distributor?** `GICD_ISENABLERn` reads
/// back the enable bits. Tests only: the masking test reads what the handler left.
#[cfg(test)]
pub(crate) fn is_enabled(intid: u32) -> bool {
    let guard = GIC.lock();
    let gic = guard
        .as_ref()
        .expect("gic::is_enabled before gic::initialize");
    let offset = GICD_ISENABLER + 4 * (intid / 32) as usize;
    // SAFETY: as `distributor_write32`: a register of the mapped distributor, 4-byte aligned.
    let word = unsafe { core::ptr::read_volatile((gic.gicd as usize + offset) as *const u32) };
    word & (1 << (intid % 32)) != 0
}

/// Raise a Software Generated Interrupt (INTID 0-15) on core 0.
///
/// A controllable interrupt with no hardware behind it. The whole "an interrupt becomes a
/// message" path can be tested with this: raise the SGI, watch a blocked thread wake.
pub(crate) fn send_sgi(intid: u32, target_cpu: usize) {
    debug_assert!(intid < 16, "SGIs are INTID 0-15");
    debug_assert!(target_cpu < 8, "GICv2 SGIR targets at most 8 cores");
    let guard = GIC.lock();
    let gic = guard
        .as_ref()
        .expect("gic::send_sgi before gic::initialize");

    gic.distributor_write32(
        GICD_SGIR,
        (1 << (GICD_SGIR_TARGET_SHIFT + target_cpu as u32)) | intid,
    );
}

/// Take the interrupt. **Reading `IAR` is what acknowledges it**, so this has a side effect
/// and must be called exactly once per interrupt.
///
/// Returns [`SPURIOUS`] (1023) if the GIC changed its mind. Do nothing with that, and in
/// particular do **not** call [`end_of_interrupt`]: signalling completion for an interrupt you
/// never took corrupts the GIC's priority stack.
pub(crate) fn acknowledge() -> u32 {
    let guard = GIC.lock();
    let gic = guard
        .as_ref()
        .expect("gic::acknowledge before gic::initialize");
    gic.cpu_read32(GICC_IAR) & GICC_IAR_INTID
}

/// "I'm finished with this one."
///
/// Until this is written, the GIC will not deliver another interrupt of **equal or lower**
/// priority. Forget it and the timer fires exactly once and then never again, which looks
/// nothing like "you forgot to write a register".
pub(crate) fn end_of_interrupt(intid: u32) {
    let guard = GIC.lock();
    let gic = guard
        .as_ref()
        .expect("gic::end_of_interrupt before gic::initialize");
    gic.cpu_write32(GICC_EOIR, intid);
}
