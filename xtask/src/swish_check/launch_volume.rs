//! **The boot on a composed image's own launch volume**: the leg installs one package onto a copy
//! of the volume `cargo xtask base-image` wrote, and Linux's tools read the result.
//!
//! Name: provisional, minted 2026-12-25 (UTC) by lane/5313-launch-volume-install.

use super::*;

/// **What the boot on the launch volume types**: one install. The volume holds no `downloads/`, so
/// the package comes over the booted system's network from the gate's package source, which the
/// leg's first boot filled.
///
/// Name: provisional, minted 2026-12-25 (UTC) by lane/5313-launch-volume-install.
const LAUNCH_VOLUME_SCRIPT: &[Line] = &[line(
    1,
    "jig install greeting@0.1.0",
    &["fetched and installed; generation 2 is live"],
)];

/// **Boot on a copy of the composed image's launch volume, install one package, and read the
/// volume back with Linux's tools** ([`crate::disk_check::launch_volume_after_run`]).
///
/// It replaces the leg's file disk, so it runs last. It does so even with `NIFE_KEEP_FILE_DISK`
/// set, because the claim is about the image's own volume. The original launch volume is never
/// booted.
///
/// Name: provisional, minted 2026-12-25 (UTC) by lane/5313-launch-volume-install.
pub(super) fn launch_volume_boots(arch: &str) -> bool {
    let volume = crate::base_image::composed_directory(arch).join(crate::base_image::LAUNCH_VOLUME);
    if let Err(e) = std::fs::copy(&volume, crate::disk::file_disk_path()) {
        eprintln!(
            "swish-check ({arch}): cannot copy {}: {e}; `cargo xtask base-image {arch} --test` \
             writes it",
            volume.display()
        );
        return false;
    }
    swish_check_boot(arch, LAUNCH_VOLUME_SCRIPT, false, None)
        && crate::disk_check::launch_volume_after_run(
            arch,
            &installed_from(arch),
            ("greeting", "0.1.0"),
        )
}
