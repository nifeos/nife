//! The IMSIC's supervisor interrupt file on this hart: the RISC-V AIA's message-signaled half.
//!
//! Each hart has its own interrupt file, a set of pending and enable bits, one per identity, that
//! a device sets by writing the identity to the file's page. The hart reads them through CSRs
//! only, so this lives under `arch/` beside the instructions it uses; the page is the device's
//! side, and `drivers::aplic` is the one device the kernel itself points at it. See
//! nifeos/record:notes/interrupts/controller-drivers.md.
//!
//! Prior art: OpenBSD's `sys/arch/riscv64/dev/imsic.c` (`imsic_attach`, `imsic_intr`) and
//! FreeBSD's `sys/riscv/riscv/imsic.c` (`imsic_intr`). Where this differs: both BSDs enable an
//! identity's bit when a handler is established for it, on the establishing hart (OpenBSD) or on
//! each hart by rendezvous (FreeBSD). This file enables every identity on every hart once and
//! leaves masking to the source, because a driver here masks by not acknowledging, and the APLIC
//! or the device then sends nothing more. The claim loop is FreeBSD's: OpenBSD takes one identity
//! per trap and relies on the trap recurring.
//!
//! Name: provisional, minted 2026-12-02 (UTC) by milestone/1065-riscv64-aia. `imsic` is the
//! specification's and both BSDs' name.

use super::instructions::{claim_stopei, write_sireg, write_siselect};
#[cfg(test)]
use super::instructions::{clear_sireg_bits, read_sireg};

// The registers, reached through `siselect` and `sireg` (RISC-V Advanced Interrupt Architecture
// 1.0, chapter 3, "Incoming MSI Controller").
/// `eidelivery`: 1 delivers the file's interrupts to the hart.
const EIDELIVERY: u64 = 0x70;
const EIDELIVERY_ENABLE: u64 = 1;
/// `eithreshold`: 0 lets every enabled identity through.
const EITHRESHOLD: u64 = 0x72;
/// `eie[k]` at `0xc0 + 2k` on RV64: the enable bits for identities 64k to 64k+63.
const EIE_BASE: u64 = 0xc0;
/// `eip[k]` at `0x80 + 2k` on RV64: the pending bits for identities 64k to 64k+63.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
#[cfg(test)]
const EIP_BASE: u64 = 0x80;
/// `stopei` carries the identity in bits 26:16.
const STOPEI_IDENTITY_SHIFT: u32 = 16;
const STOPEI_IDENTITY_MASK: u64 = 0x7ff;

/// **Open this hart's interrupt file** to identities 1 to `identities`: enable each, set the
/// threshold to let all through, then turn delivery on. Pending bits are left alone, so a message
/// that arrived before this is taken once `sie.SEIE` opens.
///
/// Context: interrupts masked, since each access is a `siselect` then a `sireg`.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1065-riscv64-aia.
pub(super) fn open_this_hart(identities: u32) {
    // `identities + 1` is a multiple of 64 (`machine_discovery::advanced_interrupt_architecture`),
    // so each register is whole.
    // Bit 0 of `eie0` is identity 0, which is read-only zero.
    for k in 0..u64::from(identities + 1).div_ceil(64) {
        write_siselect(EIE_BASE + 2 * k);
        write_sireg(u64::MAX);
    }
    write_siselect(EITHRESHOLD);
    write_sireg(0);
    write_siselect(EIDELIVERY);
    write_sireg(EIDELIVERY_ENABLE);
}

/// **Take the highest identity pending on this hart**, claiming it, or `None` when nothing is.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1065-riscv64-aia.
#[inline(always)]
pub(super) fn claim() -> Option<u32> {
    let top = claim_stopei();
    let identity = ((top >> STOPEI_IDENTITY_SHIFT) & STOPEI_IDENTITY_MASK) as u32;
    (identity != 0).then_some(identity)
}

/// **Does this hart deliver its interrupt file?** Tests only.
#[cfg(test)]
pub(super) fn is_delivering() -> bool {
    write_siselect(EIDELIVERY);
    read_sireg() & EIDELIVERY_ENABLE != 0
}

/// **Is `identity` pending in this hart's interrupt file?** Tests only, as the witness of a
/// message's arrival while interrupts are masked.
///
/// Context: interrupts masked, since the access is a `siselect` then a `sireg`.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
#[cfg(test)]
pub(super) fn is_pending(identity: u32) -> bool {
    write_siselect(EIP_BASE + 2 * u64::from(identity / 64));
    read_sireg() & 1 << (identity % 64) != 0
}

/// **Drop `identity`'s pending bit in this hart's interrupt file**, leaving every other bit.
/// Tests only, so a test's own message is not delivered once interrupts open.
///
/// Context: interrupts masked.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
#[cfg(test)]
pub(super) fn clear_pending(identity: u32) {
    write_siselect(EIP_BASE + 2 * u64::from(identity / 64));
    clear_sireg_bits(1 << (identity % 64));
}
