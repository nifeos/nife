//! APLIC driver: one supervisor-level interrupt domain of the RISC-V Advanced Platform-Level
//! Interrupt Controller, in MSI delivery mode.
//!
//! The APLIC writes each wire's chosen identity into one hart's IMSIC interrupt file. The IMSIC
//! takes the claim, through `stopei`; this driver owns each source's mode, target and enable bit,
//! and the one write a level source needs after service. See
//! nifeos/record:notes/interrupts/controller-drivers.md.
//!
//! Prior art: OpenBSD's `sys/arch/riscv64/dev/aplic.c` (`aplic_attach`, `aplic_intr_establish`,
//! `aplic_intr`), which this follows, and FreeBSD's `sys/riscv/riscv/aplic.c` as a cross-check.
//! Where this differs: `aplic_attach` writes zero to every `setie` to disable the sources, which
//! the specification defines as changing nothing ("Set interrupt-enable bits"), so
//! [`initialize`] writes ones to every `clrie` instead.
//!
//! # BUGS
//!
//! - Every source armed is configured level high, as every source QEMU `virt` and SpacemiT's K3 wire
//!   is. One the device tree wires otherwise is refused
//!   (`arch::riscv64::interrupt_controller::confirm_route`) rather than given its own mode, as
//!   OpenBSD's `aplic_intr_establish` (sys/arch/riscv64/dev/aplic.c) gives it.
//!
//! Name: provisional, minted 2026-12-02 (UTC) by milestone/1065-riscv64-aia. `aplic` is the
//! specification's and both BSDs' name for the controller, as `plic` is beside it.

use core::sync::atomic::{AtomicUsize, Ordering};

/// The domain's MMIO base (a kernel virtual address in the direct map), stored by [`initialize`].
static APLIC_BASE: AtomicUsize = AtomicUsize::new(0);

// The registers, all 32-bit MMIO from the domain's base (RISC-V Advanced Interrupt Architecture
// 1.0, chapter 4, "Advanced Platform-Level Interrupt Controller").
/// `domaincfg`: IE (bit 8) enables the domain, DM (bit 2) picks MSI delivery.
const DOMAINCFG: usize = 0x0000;
const DOMAINCFG_INTERRUPT_ENABLE: u32 = 1 << 8;
const DOMAINCFG_MSI_DELIVERY: u32 = 1 << 2;
/// `sourcecfg[source]` at `4 * source`, source 1 to 1023: the source mode.
const SOURCECFG_BASE: usize = 0x0000;
/// `sourcecfg.SM = 6`: active, level-sensitive, asserted when high.
const SOURCE_MODE_LEVEL_HIGH: u32 = 6;
/// `setipnum`: write a source to set its pending bit.
const SETIPNUM: usize = 0x1cdc;
/// `clrie[k]` at `0x1f00 + 4k`: write ones to disable sources 32k to 32k+31.
const CLEAR_ENABLE_BASE: usize = 0x1f00;
/// `setienum`: write a source to enable it.
const SETIENUM: usize = 0x1edc;
/// `target[source]` at `0x3000 + 4 * source`: hart index (bits 31:18), guest (17:12), identity
/// (10:0).
const TARGET_BASE: usize = 0x3000;
const TARGET_HART_INDEX_SHIFT: u32 = 18;
/// The highest source number any APLIC has.
const MAXIMUM_SOURCE: u32 = 1023;
/// The widest identity a `target` holds, bits 10:0.
const IDENTITY_MASK: u32 = 0x7ff;

fn base() -> usize {
    APLIC_BASE.load(Ordering::Relaxed)
}

fn write(off: usize, val: u32) {
    // SAFETY: `initialize` stored the direct-map address of the domain's register block, which
    // `mmu::initialize` mapped device-typed and whose 0x4000-plus bytes every offset here is
    // inside of.
    unsafe { core::ptr::write_volatile((base() + off) as *mut u32, val) }
}

#[cfg(test)]
fn read(off: usize) -> u32 {
    // SAFETY: as for `write`.
    unsafe { core::ptr::read_volatile((base() + off) as *const u32) }
}

/// **Bring the domain up in MSI delivery mode**, with every source disabled.
///
/// `base` is the domain's register block in the direct map, and `sources` its
/// `riscv,num-sources`. The domain's MSI address configuration belongs to the machine-level
/// domain, which firmware programs before the kernel runs (OpenSBI does, from the same tree).
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1065-riscv64-aia.
///
/// # Safety
/// `base` must be the direct-map address of a supervisor-level APLIC domain's registers, mapped
/// device-typed, and nothing else may drive that domain.
pub unsafe fn initialize(base: usize, sources: u32) {
    APLIC_BASE.store(base, Ordering::Relaxed);
    write(DOMAINCFG, 0);
    for k in 0..=(sources.min(MAXIMUM_SOURCE) as usize / 32) {
        write(CLEAR_ENABLE_BASE + 4 * k, u32::MAX);
    }
    write(
        DOMAINCFG,
        DOMAINCFG_INTERRUPT_ENABLE | DOMAINCFG_MSI_DELIVERY,
    );
}

/// **Forward `source` to the interrupt file at `hart_index` as identity `identity`**, and enable
/// it. The order is OpenBSD's `aplic_intr_establish`: mode, then target, then enable, then set
/// the pending bit by number. A write to `sourcecfg` may or may not pend a source whose wire is
/// already high (AIA specification, chapter 4, "Source configurations"), so without the last write
/// a level source asserted before this call, or armed again while still asserted, would never be
/// forwarded. The write does nothing to a wire that is low.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1065-riscv64-aia.
pub fn arm(source: u32, hart_index: usize, identity: u32) {
    debug_assert!((1..=MAXIMUM_SOURCE).contains(&source), "source {source}");
    write(SOURCECFG_BASE + 4 * source as usize, SOURCE_MODE_LEVEL_HIGH);
    write(
        TARGET_BASE + 4 * source as usize,
        ((hart_index as u32) << TARGET_HART_INDEX_SHIFT) | (identity & IDENTITY_MASK),
    );
    write(SETIENUM, source);
    write(SETIPNUM, source);
}

/// **Forward `source` again if its wire is still asserted**: the end of service for a level
/// source. In MSI mode the APLIC clears a level source's pending bit when it sends the message
/// and then waits for the wire to fall, so a device still asserting after its driver ran would
/// never be heard again. Setting the pending bit by number is the specification's second remedy
/// ("Special consideration for level-sensitive interrupt sources"), and what
/// OpenBSD's `aplic_intr` does after each handler. The write does nothing to a wire that is low.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1065-riscv64-aia.
pub fn retrigger(source: u32) {
    write(SETIPNUM, source);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **The domain is on and sends messages.** The machine-level domain may refuse MSI mode to
    /// a child (the DM bit is read-only where the hardware has one mode); QEMU's child takes it,
    /// and a domain left in direct mode would deliver nothing to an IMSIC, silently.
    ///
    /// Falsification: attested 2026-12-03. With `NIFE_AIA=1` and `initialize` leaving
    /// `domaincfg.IE` clear, it fails: the domain is off. QEMU hardwires DM to 1 here, so leaving
    /// that out changes nothing.
    #[test_case]
    fn the_domain_is_enabled_in_msi_delivery_mode() {
        if base() == 0 {
            crate::testing::skip!("no APLIC on this machine");
        }
        let domaincfg = read(DOMAINCFG);
        assert_ne!(
            domaincfg & DOMAINCFG_INTERRUPT_ENABLE,
            0,
            "domaincfg {domaincfg:#x}: the domain is off"
        );
        assert_ne!(
            domaincfg & DOMAINCFG_MSI_DELIVERY,
            0,
            "domaincfg {domaincfg:#x}: the domain delivers directly, not by message"
        );
    }
}
