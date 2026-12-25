//! **Whether `base-image` left a whole composed image**: the check a `--composed` leg makes before
//! it boots one, so that an older kernel or boot file beside a newer archive is refused rather than
//! booted.
//!
//! Name: provisional, minted 2026-12-25 (UTC) by lane/5313-installed-files.

/// **Whether `base-image` left a whole image for `arch` in `dir`**: the archive, then the file that
/// boots it (`esp/EFI/BOOT/BOOTX64.EFI` on x86_64, `kernel` elsewhere), written no earlier than the
/// archive. `Err` says which is missing or older.
pub(super) fn composed_image_is_whole(arch: &str, dir: &std::path::Path) -> Result<(), String> {
    let archive = dir.join("initrd.img");
    let boots = if arch == "x86_64" {
        dir.join("esp/EFI/BOOT/BOOTX64.EFI")
    } else {
        dir.join("kernel")
    };
    let written = |path: &std::path::Path| {
        std::fs::metadata(path)
            .and_then(|m| m.modified())
            .map_err(|_| format!("no {}", path.display()))
    };
    let archive_written = written(&archive)?;
    if written(&boots)? < archive_written {
        return Err(format!(
            "{} is older than {}",
            boots.display(),
            archive.display()
        ));
    }
    let recipes = dir.join(crate::base_image::RECIPES);
    if !recipes.is_dir() {
        return Err(format!(
            "no {} (only a `--test` composition writes the recipe packages the seed reads)",
            recipes.display()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory holding `files`, each written in the order given, so a later one is no older.
    fn image_with(name: &str, files: &[&str]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("nife-whole-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for file in files {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"x").unwrap();
        }
        dir
    }

    /// Set `file`'s modification time an hour before now.
    fn age(dir: &std::path::Path, file: &str) {
        let hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::File::options()
            .write(true)
            .open(dir.join(file))
            .unwrap()
            .set_modified(hour_ago)
            .unwrap();
    }

    #[test]
    fn a_composed_image_is_whole_only_with_its_recipes_and_a_boot_file_no_older_than_its_archive() {
        let whole = image_with("whole", &["initrd.img", "kernel", "recipes/r.nifepkg"]);
        assert_eq!(composed_image_is_whole("aarch64", &whole), Ok(()));

        let no_archive = image_with("no-archive", &["kernel"]);
        let refused = composed_image_is_whole("riscv64", &no_archive).unwrap_err();
        assert!(
            refused.starts_with("no ") && refused.ends_with("initrd.img"),
            "{refused}"
        );

        let no_kernel = image_with("no-kernel", &["initrd.img"]);
        let refused = composed_image_is_whole("aarch64", &no_kernel).unwrap_err();
        assert!(refused.ends_with("kernel"), "{refused}");

        let stale = image_with("stale", &["initrd.img", "kernel", "recipes/r.nifepkg"]);
        age(&stale, "kernel");
        let refused = composed_image_is_whole("aarch64", &stale).unwrap_err();
        assert!(refused.contains("is older than"), "{refused}");

        // x86_64 boots the loader in `esp/`, not the kernel beside it.
        let x86 = image_with(
            "x86",
            &[
                "initrd.img",
                "kernel",
                "esp/EFI/BOOT/BOOTX64.EFI",
                "recipes/r.nifepkg",
            ],
        );
        assert_eq!(composed_image_is_whole("x86_64", &x86), Ok(()));
        age(&x86, "esp/EFI/BOOT/BOOTX64.EFI");
        assert!(composed_image_is_whole("x86_64", &x86).is_err());
        let x86_no_loader = image_with("x86-no-loader", &["initrd.img", "kernel"]);
        assert!(composed_image_is_whole("x86_64", &x86_no_loader).is_err());

        // A release composition copies no recipe packages, and the seed needs them.
        let release = image_with("release", &["initrd.img", "kernel"]);
        let refused = composed_image_is_whole("aarch64", &release).unwrap_err();
        assert!(refused.contains("--test"), "{refused}");

        for dir in [
            whole,
            no_archive,
            no_kernel,
            stale,
            x86,
            x86_no_loader,
            release,
        ] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}
