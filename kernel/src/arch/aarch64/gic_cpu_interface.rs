//! The GICv3 CPU interface, `ICC_*_EL1`; the rest of the GIC is `drivers/gicv3.rs`. Registers and
//! barriers: nifeos/record:notes/aarch64-port.md, "The GICv3 CPU interface".
//!
//! # BUGS
//!
//! - **Only `ICC_AP1R0_EL1` is cleared**, and not `AP1R1`-`AP1R3`, which exist past five priority
//!   bits. OpenBSD, NetBSD and FreeBSD clear none of them at bring-up; Arm IHI 0069
//!   (`ICC_AP1R<n>_EL1`) permits writing 0. Firmware here took no interrupts, those registers
//!   matter only past 32 active priority levels, and no write rests on an untested `PRIbits` read.
//! - **Aff0 above 15 needs `ICC_CTLR_EL1.RSS`.** [`send_sgi`] refuses one; `smp.rs` seats none.
//!
//! Name: provisional (`gic_cpu_interface`), named for the GIC architecture's own term for this half
//! of the controller.

use core::arch::asm;

use super::instructions;

/// This core's affinity, packed the way `GICR_TYPER[63:32]` states a redistributor's owner:
/// Aff3.Aff2.Aff1.Aff0, one byte each.
pub(crate) fn redistributor_affinity() -> u32 {
    let mpidr = instructions::read_mpidr();
    ((((mpidr >> 32) & 0xff) << 24) | (mpidr & 0xff_ffff)) as u32
}

/// **Bring this core's CPU interface up.** Run on every core, after its redistributor is awake.
///
/// # Panics
/// If `ICC_SRE_EL1.SRE` will not set, which means an EL2 above us has the system-register interface
/// disabled (`ICC_SRE_EL2.Enable` clear). `boot.s`'s EL2 drop sets it when this kernel was entered
/// at EL2; a hypervisor we did not write might not.
pub(crate) fn initialize_this_cpu() {
    let sre: u64;
    // SAFETY: the adapter calls this only on a machine whose tree names a GICv3 and whose
    // distributor confirmed it. ICC_SRE_EL1 then exists, or its access is UNDEFINED and traps into
    // the exception handler, which panics: loud either way. `ID_AA64PFR0_EL1.GIC` is deliberately
    // not the guard, because under HVF it reads zero while the registers work (see
    // `machine_discovery::gic`). Setting SRE only changes how the ICC registers below are reached;
    // `isb` (inside the write) so the read-back sees the write.
    unsafe {
        instructions::write_icc_sre_synchronized(instructions::read_icc_sre() | 1);
        sre = instructions::read_icc_sre();
    }
    assert!(
        sre & 1 != 0,
        "gic: ICC_SRE_EL1.SRE will not set; an EL2 above this kernel has the GICv3 system-register \
         interface disabled, and no interrupt can be delivered"
    );

    // SAFETY: the system-register interface is enabled (asserted above). Each write configures only
    // this core's CPU interface. Mask, binary point, group enable is OpenBSD's order
    // (`agintc_cpuinit`); control before the enable, with an `isb` after each of the two, is
    // FreeBSD's (`gic_v3_cpu_init`, whose `gic_icc_write` ends in `isb`).
    unsafe {
        asm!(
            "msr icc_pmr_el1, {pmr}",
            "msr icc_bpr1_el1, xzr",
            "msr icc_ctlr_el1, xzr",
            "msr icc_ap1r0_el1, xzr",
            "isb",
            "msr icc_igrpen1_el1, {one}",
            "isb",
            pmr = in(reg) 0xffu64,
            one = in(reg) 1u64,
            options(nostack, preserves_flags),
        );
    }
}

/// Take the interrupt: read `ICC_IAR1_EL1`, which acknowledges it, and return its INTID. The four
/// special INTIDs (1020-1023) are returned as read; the adapter treats them as spurious.
#[inline]
pub(crate) fn acknowledge() -> u32 {
    let iar: u64;
    // SAFETY: the interface is enabled (`initialize_this_cpu` ran on this core before interrupts
    // were unmasked). The read has a side effect on the GIC, which is the point, and `dsb sy`
    // completes it before the handler touches any device (OpenBSD `agintc_iack`).
    unsafe {
        asm!(
            "mrs {}, icc_iar1_el1",
            "dsb sy",
            out(reg) iar,
            options(nostack, preserves_flags),
        );
    }
    (iar & 0xff_ffff) as u32
}

/// **The INTID of this core's highest-priority pending interrupt**, without acknowledging it:
/// `ICC_HPPIR1_EL1`, which reads 1023 when nothing is pending. Tests only, where with interrupts
/// masked it is the witness that a message reached this core.
#[cfg(test)]
pub(crate) fn highest_pending() -> u32 {
    let hppir: u64;
    // SAFETY: the interface is enabled on this core; the read has no side effect.
    unsafe {
        asm!(
            "mrs {}, icc_hppir1_el1",
            out(reg) hppir,
            options(nomem, nostack, preserves_flags),
        );
    }
    (hppir & 0xff_ffff) as u32
}

/// **This core's running priority**, `ICC_RPR_EL1` bits 7:0: the priority of the highest-priority
/// interrupt this core has acknowledged and not yet ended, or the idle priority when there is none
/// (Arm IHI 0069H.b, section 12.2.20). Reading it has no side effect and takes no lock.
#[inline]
pub(crate) fn running_priority() -> u8 {
    let rpr: u64;
    // SAFETY: the interface is enabled on this core (the caller checked); the read has no side
    // effect.
    unsafe {
        asm!(
            "mrs {}, icc_rpr_el1",
            out(reg) rpr,
            options(nomem, nostack, preserves_flags),
        );
    }
    (rpr & 0xff) as u8
}

/// "Finished with this one": drop the running priority and deactivate (`EOImode` 0).
#[inline]
pub(crate) fn end_of_interrupt(intid: u32) {
    // SAFETY: the interface is enabled; the write retires one interrupt this core acknowledged.
    // `isb` per OpenBSD `agintc_eoi`.
    unsafe {
        asm!(
            "msr icc_eoir1_el1, {}",
            "isb",
            in(reg) u64::from(intid),
            options(nostack, preserves_flags),
        );
    }
}

/// Raise SGI `intid` (0-15) on the core whose `MPIDR_EL1` is `mpidr`.
///
/// `ICC_SGI1R_EL1` names a target as a cluster (Aff3.Aff2.Aff1) plus a 16-bit list of Aff0 values
/// in it, the encoding OpenBSD's `agintc_send_ipi` builds: Aff3 at bit 48, Aff2 at 32, INTID at 24,
/// Aff1 at 16, the target list in bits 15:0.
pub(crate) fn send_sgi(intid: u32, mpidr: u64) {
    assert!(intid < 16, "SGIs are INTID 0-15");
    let aff0 = mpidr & 0xff;
    assert!(
        aff0 < 16,
        "gic: Aff0 {aff0} needs ICC_CTLR_EL1.RSS, which this kernel does not use"
    );
    let aff1 = (mpidr >> 8) & 0xff;
    let aff2 = (mpidr >> 16) & 0xff;
    let aff3 = (mpidr >> 32) & 0xff;
    let value = (aff3 << 48) | (aff2 << 32) | (u64::from(intid) << 24) | (aff1 << 16) | (1 << aff0);
    // SAFETY: the interface is enabled. `dsb ishst` makes this core's earlier stores (an inbox the
    // target is about to read) visible before the SGI can arrive; `isb` issues the write before
    // anything after it. FreeBSD has both: `intr_ipi_send`, `gic_v3_ipi_send`. The `dsb` orders
    // memory, so no `nomem`.
    unsafe {
        asm!(
            "dsb ishst",
            "msr icc_sgi1r_el1, {}",
            "isb",
            in(reg) value,
            options(nostack, preserves_flags),
        );
    }
}
