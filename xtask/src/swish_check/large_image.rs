//! **The boots with 1 GiB of memory** (the image-bound ruling of 2026-12-09 UTC and the
//! growth-margin ruling of 2026-12-12 UTC): each leg's large-image boot, the `--window-image` boot,
//! and the check that the kernel gave the progenitor more than the old fixed root on them. Cut from
//! `boot.rs` along that seam when it reached §266's ceiling.
//!
//! Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.

use super::*;

/// **The one boot with 1 GiB of memory** (the image-bound ruling of 2026-12-09 UTC): it types
/// [`SWISH_CHECK_LARGE_IMAGE_BOOT`] against the disk the first boot left, building nothing. Every
/// other boot keeps the runners' 256 MiB.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/spawn-image-ceiling.
pub(super) fn large_image_boots(arch: &str) -> bool {
    LARGE_IMAGE_BOOT.store(true, std::sync::atomic::Ordering::Relaxed);
    let passed = swish_check_boot(arch, SWISH_CHECK_LARGE_IMAGE_BOOT, false, None);
    LARGE_IMAGE_BOOT.store(false, std::sync::atomic::Ordering::Relaxed);
    passed
}

/// **The `--window-image` boot**: [`SWISH_CHECK_WINDOW_IMAGE_BOOT`] on a fresh disk with
/// [`LARGE_IMAGE_BOOT_MEMORY`], which installs nothing, so there is no table to read back.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
pub(super) fn window_image_boots(arch: &str) -> bool {
    LARGE_IMAGE_BOOT.store(true, std::sync::atomic::Ordering::Relaxed);
    let passed = swish_check_boot(arch, SWISH_CHECK_WINDOW_IMAGE_BOOT, true, None);
    LARGE_IMAGE_BOOT.store(false, std::sync::atomic::Ordering::Relaxed);
    passed && crate::disk_check::installed_table_after_run(arch, false)
}

/// **Whether the boot being started is [`large_image_boots`]'s**, which [`swish_check_runner`]
/// gives [`LARGE_IMAGE_BOOT_MEMORY`]. A flag beside the boot rather than a parameter of every
/// boot, because one boot of a leg takes it.
pub(super) static LARGE_IMAGE_BOOT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// The guest memory [`large_image_boots`] asks the runner for, in QEMU's spelling.
pub(super) const LARGE_IMAGE_BOOT_MEMORY: &str = "1G";

/// The kernel's line naming the progenitor's root region, up to its page count.
const PROGENITOR_BUDGET_LINE: &str = "progenitor budget: ";

/// **The pages the progenitor's root region had before it grew with the machine**: the kernel's
/// `PROGENITOR_BUILD_PAGES`, 63 MiB, which every machine got whatever it had. The kernel keeps it
/// as the floor, so a boot with [`LARGE_IMAGE_BOOT_MEMORY`] that gives no more than this did not
/// size the root from the machine.
const FIXED_BUILD_PAGES: u64 = 12288 + 3584 + 256;

/// **The page count on the kernel's [`PROGENITOR_BUDGET_LINE`]**, or `None` when the transcript
/// has no such line or its count does not parse.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
fn progenitor_budget_pages(transcript: &str) -> Option<u64> {
    let after =
        &transcript[transcript.find(PROGENITOR_BUDGET_LINE)? + PROGENITOR_BUDGET_LINE.len()..];
    let digits = after
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(after.len());
    after[..digits].parse().ok()
}

/// **A complaint unless the kernel gave the progenitor more than [`FIXED_BUILD_PAGES`]**, for the
/// boot with [`LARGE_IMAGE_BOOT_MEMORY`].
pub(super) fn progenitor_budget_complaint(transcript: &str) -> Option<String> {
    match progenitor_budget_pages(transcript) {
        Some(pages) if pages > FIXED_BUILD_PAGES => None,
        Some(pages) => Some(format!(
            "with {LARGE_IMAGE_BOOT_MEMORY} of memory the kernel gave the progenitor {pages} \
             pages, no more than the old fixed {FIXED_BUILD_PAGES}: its root region did not grow \
             with the machine"
        )),
        None => Some(format!(
            "the kernel never said {PROGENITOR_BUDGET_LINE:?}, so how much memory user space got \
             is unknown"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The kernel's budget line is read up to its count, and a count at or under the old fixed
    /// size is a complaint, as is a transcript without the line.
    #[test]
    fn the_large_boot_needs_more_than_the_old_fixed_budget() {
        let line = |pages: u64| {
            format!("  uart interrupt   : 33\n  progenitor budget: {pages} pages of 250000 free\n")
        };
        assert_eq!(progenitor_budget_pages(&line(240_000)), Some(240_000));
        assert_eq!(progenitor_budget_complaint(&line(240_000)), None);
        assert!(progenitor_budget_complaint(&line(FIXED_BUILD_PAGES)).is_some());
        assert!(progenitor_budget_complaint("no such line\n").is_some());
    }
}
