//! **Remote fences through SBI RFENCE**: shooting down a translation, an address space, or the
//! instruction cache on other harts, and the count bench builds keep.
//!
//! Name: provisional (lane maintainer/split-parents-to-zero, 2026-10-13 UTC).

use super::*;

/// The SBI RFENCE extension id, "RFNC" in ASCII. Both remote-fence calls below live in it.
pub(super) const SBI_RFENCE_EID: usize = 0x5246_4E43;

/// The RFENCE `size` meaning "every address": all-ones (OpenSBI's `SBI_TLB_FLUSH_ALL`).
///
/// For [`sbi_remote_sfence_vma_asid`] it reaches `sfence.vma x0, asid`; `start = size = 0` would
/// flush every ASID on every target. See nifeos/record:notes/riscv-tlb-shootdown.md, "The `size` argument is a
/// trap".
pub(super) const SBI_RFENCE_ALL: usize = usize::MAX;

/// How many remote RFENCEs this boot has issued, in bench builds only, off the shipping TLB path.
///
/// Each is an `ecall` into firmware, and a single-hart boot must issue none. See
/// nifeos/record:notes/benchmarks/riscv-map-new-and-the-rfence-probe.md.
#[cfg(feature = "bench")]
pub(super) static REMOTE_FENCES: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);

/// Record one issued RFENCE. See [`REMOTE_FENCES`].
#[cfg(feature = "bench")]
pub(super) fn note_remote_fence() {
    REMOTE_FENCES.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
}

/// Remote RFENCEs issued so far this boot. Bench builds only; see [`REMOTE_FENCES`].
#[cfg(feature = "bench")]
pub fn remote_fence_count() -> u64 {
    REMOTE_FENCES.load(core::sync::atomic::Ordering::Relaxed)
}

/// Set if a round ever ran with interrupts enabled: the witness `mmu::tests` reads. Test builds
/// only.
#[cfg(test)]
pub(super) static ROUND_RAN_UNMASKED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// **One maintenance round**: `local` on this hart, then `remote`, handed the mask of every other
/// online hart when there is one.
///
/// Both halves run on one core, because the local half covers the core that runs it and the mask
/// leaves out the core that reads it. So interrupts are masked from before `local` until `remote`
/// returns, whatever the caller held, and then restored.
///
/// Either the mask load sees a joining hart, or what that hart runs after its join sees this hart's
/// write.
#[inline(always)]
pub(super) fn fence_every_hart(local: impl FnOnce(), remote: impl FnOnce(usize)) {
    let interrupts_were_enabled = interrupts::disable();
    #[cfg(test)]
    if interrupts::is_enabled() {
        ROUND_RAN_UNMASKED.store(true, core::sync::atomic::Ordering::Relaxed);
    }
    local();
    // PAIR: the sweep after the `ONLINE_MASK` join in `secondary_main` (`smp.rs`), and the
    // `fence.i` a joining hart runs after that join (`initialize_secondary`).
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    let others = crate::smp::online_harts_mask() & !(1usize << crate::cpu::id());
    if others != 0 {
        remote(others);
    }
    interrupts::restore(interrupts_were_enabled);
}

/// Shoot down the translations for `[start, start + size)` on the harts in `hart_mask` through SBI
/// RFENCE, since RISC-V has no hardware TLB broadcast. See `mmu::flush_tlb`.
pub fn sbi_remote_sfence_vma(hart_mask: usize, start: usize, size: usize) {
    const SBI_REMOTE_SFENCE_VMA_FID: usize = 1;
    #[cfg(feature = "bench")]
    note_remote_fence();
    // SAFETY: remote_sfence_vma with (hart bitmap, mask base 0, start, size). TLB maintenance on
    // other harts, which is always sound. The result is ignored, as it always was.
    unsafe {
        sbi::call(
            SBI_RFENCE_EID,
            SBI_REMOTE_SFENCE_VMA_FID,
            [hart_mask, 0, start, size, 0, 0],
        )
    };
}

/// Discard every translation tagged `asid` on the harts in `hart_mask` (`sfence.vma x0, asid`),
/// the remote half of `mmu::flush_asid`. Returns once every target has drained it, since OpenSBI's
/// RFENCE is synchronous, which lets the ASID tag another space; targets service it with S-mode
/// interrupts masked. See nifeos/record:notes/riscv-tlb-shootdown.md.
///
/// # BUGS
///
/// - A firmware that implemented RFENCE asynchronously would break this silently.
/// - `hart_mask` is relative to base 0, so it reaches harts 0..63 only.
pub fn sbi_remote_sfence_vma_asid(hart_mask: usize, asid: u16) {
    const SBI_REMOTE_SFENCE_VMA_ASID_FID: usize = 2;
    #[cfg(feature = "bench")]
    note_remote_fence();
    let args = [hart_mask, 0, 0, SBI_RFENCE_ALL, asid as usize, 0];
    // SAFETY: remote_sfence_vma_asid with (hart bitmap, mask base 0, start 0, size all, asid). TLB
    // maintenance on other harts, which is always sound. The result is ignored, as it always was.
    unsafe { sbi::call(SBI_RFENCE_EID, SBI_REMOTE_SFENCE_VMA_ASID_FID, args) };
}

/// Execute `fence.i` on the harts in `hart_mask` through SBI RFENCE: the cross-hart half of
/// [`sync_icache`], since `fence.i` orders only the local hart's fetch.
pub fn sbi_remote_fence_i(hart_mask: usize) {
    const SBI_REMOTE_FENCE_I_FID: usize = 0;
    // SAFETY: remote_fence_i with (hart bitmap, mask base 0). Instruction-fetch ordering on other
    // harts, which is always sound. The result is ignored, as it always was.
    unsafe {
        sbi::call(
            SBI_RFENCE_EID,
            SBI_REMOTE_FENCE_I_FID,
            [hart_mask, 0, 0, 0, 0, 0],
        )
    };
}
