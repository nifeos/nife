//! The disks a boot is given: the virtio image, the RedoxFS images the FS server opens, the
//! GPT and NVMe fixtures, and the blank disk milestone 57 writes a table onto.
//!
//! Every one is remade per boot, so a run meets a fresh fixture rather than whatever the last
//! one wrote.

use crate::host::{run, workspace_root};
use crate::manual::doc_store;

/// Where the nifefs disk image is written.
pub(crate) fn disk_path() -> String {
    workspace_root()
        .join("target/nifefs.img")
        .display()
        .to_string()
}

/// The PCIe transport's copy of the disk image, a sibling of [`disk_path`]. Two files because
/// both transports are now attached **writable** (milestone 32's write path) and QEMU's image
/// locking refuses to attach one file to two devices once either attachment can write. The
/// runner derives this name from `NIFE_DISK`, so the two stay in lockstep.
fn disk_pci_path() -> String {
    workspace_root()
        .join("target/nifefs-pci.img")
        .display()
        .to_string()
}

/// Build the nifefs disk images the virtio-blk driver will read and write.
///
/// Generated, never checked in, through the same `nifefs::write_image` the userspace filesystem
/// server reads back, so the format has one definition. `scratch` is the write-path tests' one
/// block: the driver writes a pattern there and reads it back, so nothing else on the disk is a
/// write target. Regenerating per run rebuilds scratch to zeros, keeping runs independent.
pub(crate) fn mkdisk() -> bool {
    let Some(img) = nifefs_disk() else {
        eprintln!("mkdisk: could not build the image");
        return false;
    };
    // One identical image per transport; see disk_pci_path for why they cannot share a file.
    for path in [disk_path(), disk_pci_path()] {
        if let Err(e) = std::fs::write(&path, &img) {
            eprintln!("mkdisk: could not write {path}: {e}");
            return false;
        }
    }
    true
}

/// The bytes [`mkdisk`] writes.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/announce-needs-its-window.
pub(crate) fn nifefs_disk() -> Option<Vec<u8>> {
    let files: [(&str, &[u8]); 3] = [
        (
            "motd",
            b"nife: read from a virtio disk, by a driver at EL0.\n",
        ),
        (
            "readme",
            b"this file came off a real block device through a userspace driver.\n",
        ),
        ("scratch", &[0u8; 512]),
    ];
    let size = nifefs::image_size(&files).max(64 * 1024); // pad to a friendly size
    let mut img = std::vec![0u8; size];
    nifefs::write_image(&files, &mut img).ok()?;
    Some(img)
}

// ===========================================================================================
// The file servers and the file disk.
//
// Each server binary is out-of-workspace, built for the bare targets, release so the initial
// ramdisk stays small. The file disk is made HOST-side by `ext4_from_tree` with `rsext4`, the
// implementation the ext4 server opens it with; the server never formats. RedoxFS's own crash and
// blank disks are made by the redoxfs_host tool. See notes/fs-server.md.
// ===========================================================================================

/// Build the file servers' ELFs for `triple`: the ext4 server program, which serves every boot
/// disk (milestone 1131 (ext4 becomes the launch store, and Linux reads the image)), and the
/// RedoxFS server with `mkfs`. Each is its own workspace, so each takes `--manifest-path` and its
/// artifacts land under its own `target/`.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-cut-over.
pub(crate) fn file_servers_build(triple: &str) -> bool {
    ext4_server_program_build(triple) && redoxfs_server_only_build(triple)
}

/// The root of the `nifeos/ext4` checkout Cargo fetched for the pin.
fn ext4_checkout_root() -> Option<std::path::PathBuf> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let manifest = workspace_root().join("Cargo.toml");
    let out = std::process::Command::new(&cargo)
        .args(["metadata", "--format-version", "1", "--manifest-path"])
        .arg(&manifest)
        .output()
        .ok()?;
    if !out.status.success() {
        eprintln!(
            "ext4: cargo metadata failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    match crate::farm::copied::package_directories(&text, &["ext4_server"]) {
        Ok(directories) => directories
            .get("ext4_server")
            .and_then(|directory| directory.parent())
            .and_then(std::path::Path::parent)
            .map(std::path::Path::to_path_buf),
        Err(error) => {
            eprintln!("ext4: {error}");
            None
        }
    }
}

/// The manifest of the ext4 crate `name` in the pinned checkout, or a message saying why not.
pub(crate) fn ext4_manifest(name: &str) -> Option<String> {
    let root = ext4_checkout_root()?;
    let manifest = root.join("ext4").join(name).join("Cargo.toml");
    if manifest.exists() {
        Some(manifest.display().to_string())
    } else {
        eprintln!("ext4: {} is not in the pinned checkout", manifest.display());
        None
    }
}

/// The directory the ext4 build for `revision` writes under this workspace, relative to it.
///
/// Name: provisional.
fn ext4_target_relative(revision: &str) -> String {
    format!("target/ext4-pin/{revision}")
}

/// The pinned revision of `ext4_server` in `lock`, or `None` when it is a `[patch]` checkout.
///
/// Name: provisional.
fn ext4_pin_revision_from_lock(lock: &str) -> Result<Option<String>, String> {
    let mut packages = lock.split("[[package]]").filter(|block| {
        block
            .lines()
            .any(|line| line.trim() == "name = \"ext4_server\"")
    });
    match (packages.next(), packages.next()) {
        (None, _) => Err("Cargo.lock has no ext4_server package".into()),
        (Some(_), Some(_)) => Err("Cargo.lock has more than one ext4_server package".into()),
        (Some(block), None) => {
            let Some(source) = block
                .lines()
                .find_map(|line| line.trim().strip_prefix("source = "))
            else {
                return Ok(None);
            };
            let source = source.trim().trim_matches('"');
            let Some((_, revision)) = source.rsplit_once('#') else {
                return Err(format!("ext4_server source has no revision: {source}"));
            };
            if revision.len() != 40 || !revision.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(format!(
                    "ext4_server revision is not 40 hexadecimal digits: {revision}"
                ));
            }
            Ok(Some(revision.to_string()))
        }
    }
}

/// The pinned ext4 revision, or a hash of the patched checkout's path.
///
/// Name: provisional.
fn ext4_pin_revision() -> Result<String, String> {
    let lock_path = workspace_root().join("Cargo.lock");
    let lock =
        std::fs::read_to_string(&lock_path).map_err(|e| format!("{}: {e}", lock_path.display()))?;
    if let Some(revision) = ext4_pin_revision_from_lock(&lock)? {
        return Ok(revision);
    }
    let root = ext4_checkout_root().ok_or_else(|| {
        "no ext4_server checkout root to name the patched target folder".to_string()
    })?;
    let digest = measured_boot::sha256(root.as_os_str().as_encoded_bytes());
    Ok(format!(
        "patched-{}",
        String::from_utf8_lossy(&measured_boot::hex(&digest))
    ))
}

/// Where the pinned ext4 build puts its artifacts under this workspace. The folder carries the
/// pinned revision, so a build never reuses another revision's artifacts. Folders of earlier
/// revisions are not removed; delete them by hand to free the space.
pub(crate) fn ext4_target_dir() -> Result<String, String> {
    let revision = ext4_pin_revision()?;
    Ok(workspace_root()
        .join(ext4_target_relative(&revision))
        .display()
        .to_string())
}

/// The ELF of `name`, one of the ext4 server program's workspace's binaries, for a target triple,
/// relative to this workspace.
///
/// Name: provisional.
pub(crate) fn ext4_program_relative_elf(triple: &str, name: &str) -> Result<String, String> {
    Ok(format!(
        "{}/{triple}/release/{name}",
        ext4_target_relative(&ext4_pin_revision()?)
    ))
}

/// Build the ext4 server program for `triple` from the pinned `nifeos/ext4` checkout.
pub(crate) fn ext4_server_program_build(triple: &str) -> bool {
    let Some(manifest) = ext4_manifest("ext4_server_program") else {
        return false;
    };
    let target_dir = match ext4_target_dir() {
        Ok(target_dir) => target_dir,
        Err(error) => {
            eprintln!("ext4: {error}");
            return false;
        }
    };
    run(
        "cargo",
        &[
            "build",
            "--manifest-path",
            &manifest,
            "--target-dir",
            &target_dir,
            "--release",
            "--target",
            triple,
        ],
    )
}

/// The ELF of `name`, one of the ext4 server program's workspace's binaries
/// (`ext4_server_program`, `ext4_formatter`), for a target triple.
pub(crate) fn ext4_program_elf(triple: &str, name: &str) -> Result<String, String> {
    Ok(workspace_root()
        .join(ext4_program_relative_elf(triple, name)?)
        .display()
        .to_string())
}

/// **The root of the pinned `nifeos/display` checkout.**
///
/// **The contract pins stay in step with nife.** In `compositor_program`, the `moho_abi` and
/// `user_mode_runtime` revisions must equal the revisions nife pins for the same crates, and
/// `startup_page_contract` and `driver_process_contract` come from nife at the nife revision
/// `compositor_program` names. An incompatible change to `moho_abi` or `user_mode_runtime` lands
/// in the contract crate first, then its pins in `compositor_program`, then nife's pin of
/// `nifeos/display`, and then nife's own pins if they move.
///
/// BUGS: [`contract_pins_agree`] holds only the first half, the `moho_abi` and `user_mode_runtime`
/// revisions, and the order above cannot be followed for `startup_page_contract` and
/// `driver_process_contract`, whose home is nife. A change to either lands in three steps: nife
/// accepts the new form beside the old one, `nifeos/display` moves its pin and nife takes that
/// revision, and then nife drops the old form. The addresses and grant slots that
/// `kernel/src/user/compositor_service.rs` marks "Must match" with
/// `nifeos/display:compositor_program/src/main.rs` cross the same boundary and take the same
/// three steps. Those orders are written rules; `nifeos/display`'s `AGENTS.md` still gives the
/// first order alone and takes the correction in that repository.
fn display_checkout_root() -> Option<std::path::PathBuf> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let manifest = workspace_root().join("Cargo.toml");
    let out = std::process::Command::new(&cargo)
        .args(["metadata", "--format-version", "1", "--manifest-path"])
        .arg(&manifest)
        .output()
        .ok()?;
    if !out.status.success() {
        eprintln!(
            "display: cargo metadata failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    match crate::farm::copied::package_directories(&text, &["compositor"]) {
        Ok(directories) => directories
            .get("compositor")
            .and_then(|directory| directory.parent())
            .and_then(std::path::Path::parent)
            .map(std::path::Path::to_path_buf),
        Err(error) => {
            eprintln!("display: {error}");
            None
        }
    }
}

/// The `Cargo.lock` text's pinned revision for `name`, with the validation
/// [`ext4_pin_revision_from_lock`] applies, or `None` when it is a `[patch]` checkout.
fn pin_revision_from_lock(lock: &str, name: &str) -> Result<Option<String>, String> {
    let marker = format!("name = \"{name}\"");
    let mut packages = lock
        .split("[[package]]")
        .filter(|block| block.lines().any(|line| line.trim() == marker));
    match (packages.next(), packages.next()) {
        (None, _) => Err(format!("Cargo.lock has no {name} package")),
        (Some(_), Some(_)) => Err(format!("Cargo.lock has more than one {name} package")),
        (Some(block), None) => {
            let Some(source) = block
                .lines()
                .find_map(|line| line.trim().strip_prefix("source = "))
            else {
                return Ok(None);
            };
            let source = source.trim().trim_matches('"');
            let Some((_, revision)) = source.rsplit_once('#') else {
                return Err(format!("{name} source has no revision: {source}"));
            };
            if revision.len() != 40 || !revision.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(format!(
                    "{name} revision is not 40 hexadecimal digits: {revision}"
                ));
            }
            Ok(Some(revision.to_string()))
        }
    }
}

/// The pinned `compositor` revision from this workspace's `Cargo.lock`, or a hash of the patched
/// checkout's path.
fn display_pin_revision() -> Result<String, String> {
    let lock_path = workspace_root().join("Cargo.lock");
    let lock =
        std::fs::read_to_string(&lock_path).map_err(|e| format!("{}: {e}", lock_path.display()))?;
    if let Some(revision) = pin_revision_from_lock(&lock, "compositor")? {
        return Ok(revision);
    }
    let root = display_checkout_root().ok_or_else(|| {
        "no compositor checkout root to name the patched target folder".to_string()
    })?;
    let digest = measured_boot::sha256(root.as_os_str().as_encoded_bytes());
    Ok(format!(
        "patched-{}",
        String::from_utf8_lossy(&measured_boot::hex(&digest))
    ))
}

/// The directory the `nifeos/display` build for `revision` writes under this workspace, relative
/// to it.
fn display_target_relative(revision: &str) -> String {
    format!("target/display-pin/{revision}")
}

/// Where the pinned `nifeos/display` build puts its artifacts under this workspace.
pub(crate) fn display_target_dir() -> Result<String, String> {
    let revision = display_pin_revision()?;
    Ok(workspace_root()
        .join(display_target_relative(&revision))
        .display()
        .to_string())
}

/// The git revisions `moho_abi` and `user_mode_runtime` name in a `Cargo.lock`'s text, or why
/// one of them cannot be compared.
fn contract_revisions_from_lock(lock: &str) -> Result<[(&'static str, String); 2], String> {
    let revision = |name: &'static str| -> Result<String, String> {
        match pin_revision_from_lock(lock, name)? {
            Some(revision) => Ok(revision),
            None => Err(format!(
                "{name} is patched in Cargo.lock, so its revision cannot be compared"
            )),
        }
    };
    Ok([
        ("moho_abi", revision("moho_abi")?),
        (
            "user_mode_runtime",
            revision("user_mode_runtime")?,
        ),
    ])
}

/// Whether `compositor_program`'s lockfile and nife's pin the same `moho_abi` and
/// `user_mode_runtime` revisions, or why they do not.
fn contract_pins_agree(display_lock: &str, nife_lock: &str) -> Result<(), String> {
    let display = contract_revisions_from_lock(display_lock)?;
    let nife = contract_revisions_from_lock(nife_lock)?;
    for ((name, display_revision), (_, nife_revision)) in display.iter().zip(nife.iter()) {
        if display_revision != nife_revision {
            return Err(format!(
                "{name} revision differs: compositor_program pins {display_revision}, \
                 nife pins {nife_revision}"
            ));
        }
    }
    Ok(())
}

/// Build the compositor program for `target` from the pinned `nifeos/display` checkout.
pub(crate) fn compositor_program_build(target: &str) -> bool {
    let Some(root) = display_checkout_root() else {
        return false;
    };
    let display_lock_path = root.join("compositor_program/Cargo.lock");
    let display_lock = match std::fs::read_to_string(&display_lock_path) {
        Ok(lock) => lock,
        Err(error) => {
            eprintln!("compositor: {}: {error}", display_lock_path.display());
            return false;
        }
    };
    let nife_lock_path = workspace_root().join("Cargo.lock");
    let nife_lock = match std::fs::read_to_string(&nife_lock_path) {
        Ok(lock) => lock,
        Err(error) => {
            eprintln!("compositor: {}: {error}", nife_lock_path.display());
            return false;
        }
    };
    if let Err(error) = contract_pins_agree(&display_lock, &nife_lock) {
        eprintln!("compositor: {error}");
        return false;
    }
    let manifest = root.join("compositor_program/Cargo.toml");
    let manifest = manifest.display().to_string();
    let target_dir = match display_target_dir() {
        Ok(target_dir) => target_dir,
        Err(error) => {
            eprintln!("compositor: {error}");
            return false;
        }
    };
    run(
        "cargo",
        &[
            "build",
            "--manifest-path",
            &manifest,
            "--target-dir",
            &target_dir,
            "--release",
            "--locked",
            "--target",
            target,
        ],
    )
}

/// The compositor program's ELF for `target` in the pinned `nifeos/display` build.
pub(crate) fn compositor_program_elf(target: &str) -> Result<String, String> {
    Ok(std::path::Path::new(&display_target_dir()?)
        .join(target)
        .join("release")
        .join("compositor")
        .display()
        .to_string())
}

/// The FS server's own build, which [`file_servers_build`] wraps.
fn redoxfs_server_only_build(triple: &str) -> bool {
    run(
        "cargo",
        &[
            "build",
            "--manifest-path",
            "redoxfs_server/Cargo.toml",
            // Both binaries out of the one package: the server that opens an image and never
            // creates, and `mkfs` (milestone 57), which creates one and never serves.
            "--bin",
            "redoxfs_server",
            "--bin",
            "mkfs",
            "--no-default-features",
            "--features",
            "el0",
            "--release",
            "--target",
            triple,
        ],
    )
}

/// The FS-server ELF path for a target triple (always the release profile; see `file_servers_build`).
pub(crate) fn redoxfs_server_elf(triple: &str) -> String {
    workspace_root()
        .join(format!(
            "redoxfs_server/target/{triple}/release/redoxfs_server"
        ))
        .display()
        .to_string()
}

/// The `mkfs` ELF path for a target triple. Same package, same profile, same build.
pub(crate) fn mkfs_elf(triple: &str) -> String {
    workspace_root()
        .join(format!("redoxfs_server/target/{triple}/release/mkfs"))
        .display()
        .to_string()
}

/// **Where the file disk is written**: the ext4 volume at block slot 1 that the file server
/// serves. The runners derive exactly this name from `NIFE_DISK` (`${NIFE_DISK%.img}-file.img`),
/// so the two stay in lockstep.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-cut-over, for the function, the
/// file and the runners' `FILE_DISK`.
pub(crate) fn file_disk_path() -> String {
    workspace_root()
        .join("target/nifefs-file.img")
        .display()
        .to_string()
}

/// **Where the file disk's tree is staged**: the volume's root, which [`make_file_disk_of`]
/// fills and [`seed_installed`] adds to, and which `ext4_from_tree` copies onto the volume.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-cut-over.
pub(crate) fn file_disk_tree() -> std::path::PathBuf {
    workspace_root().join("target/file-disk-tree")
}

/// Drive the `redoxfs_host` tool (its own workspace) by `--manifest-path`, quietly. Returns success.
pub(crate) fn redoxfs_host(args: &[&str]) -> bool {
    let mut v = vec![
        "run",
        "--quiet",
        "--manifest-path",
        "tools/redoxfs_host/Cargo.toml",
        "--",
    ];
    v.extend_from_slice(args);
    run("cargo", &v)
}

/// **Write `image` as an ext4 volume of `mebibytes` MiB holding `tree`**, with `ext4_from_tree`
/// (`ext4/rsext4_volume` in nifeos/ext4): `rsext4` formats it and copies the tree on through the
/// adapter the on-target server mounts. Returns success, after the tool has said what failed. The
/// test disks are handed no seed, so each one written has its own random identity.
pub(crate) fn ext4_from_tree(image: &str, mebibytes: &str, tree: &str) -> bool {
    let Some(manifest) = ext4_manifest("rsext4_volume") else {
        return false;
    };
    let target_dir = match ext4_target_dir() {
        Ok(target_dir) => target_dir,
        Err(error) => {
            eprintln!("ext4: {error}");
            return false;
        }
    };
    run(
        "cargo",
        &[
            "run",
            "--quiet",
            "--locked",
            "--manifest-path",
            &manifest,
            "--target-dir",
            &target_dir,
            "--bin",
            "ext4_from_tree",
            "--",
            image,
            mebibytes,
            tree,
        ],
    )
}

/// Build the file disk the file server serves: an ext4 volume with the two fixture files
/// (`motd`, `scratch`) the client reads and writes, the shared-frame witness's two, the manual's
/// store, a symbolic link, and milestone 47's **subtree** (`sub/` with a file and a grandchild,
/// and the sibling `other/` a directory capability must not reach). Written host-side by
/// `rsext4`, the implementation that serves it. Arch-neutral (the on-disk format does not depend
/// on the CPU), so one image serves every ISA's test legs.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-cut-over.
pub(crate) fn make_file_disk() -> bool {
    make_file_disk_of(FILE_DISK_MEBIBYTES)
}

/// **How large the shared file disk is**, in MiB: every suite, benchmark and the kernel tests
/// read this size. The smallest power of two `rsext4` formats with its journal at 4 KiB blocks
/// (16 MiB is refused for want of space).
const FILE_DISK_MEBIBYTES: &str = "32";

/// **How large `script/swish-check`'s file disk is**, in MiB: twice the fixture, for
/// [`RIPGREP_CORPUS`] (milestone 121), a copy of `crates/`, and the packages the seed carries.
/// Only this gate's image grows, so the benchmarks and the suite keep the disk their notes
/// describe.
pub(crate) const SWISH_CHECK_DISK_MEBIBYTES: &str = "64";

/// **How large the `--window-image` boot's file disk is**, in MiB: [`SWISH_CHECK_DISK_MEBIBYTES`]
/// and [`INSTALLED_STD_ECHO_WINDOW`]'s 64 MiB. Only that boot's disk carries the image, so the
/// other boots neither write nor format the extra 64 MiB.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
pub(crate) const WINDOW_IMAGE_DISK_MEBIBYTES: &str = "128";

/// [`make_file_disk`] at `mebibytes` MiB rather than the fixture's size.
pub(crate) fn make_file_disk_of(mebibytes: &str) -> bool {
    let img = file_disk_path();
    // **`NIFE_KEEP_FILE_DISK=1` keeps an existing image instead of rebuilding it.** This is the
    // deliberate way to run the second-boot case: run the suite once normally, then again with this
    // set, and every mount in the second run is a mount of an image a previous *boot* wrote. That is
    // the condition the cross-boot write failure needs, and doing it this way keeps it independent of
    // which ISA leg happens to run first (the order-coupling that hid the bug for three rounds).
    // Absent the variable, each leg gets a fresh fixture, which is what makes the legs reproducible.
    if is_file_disk_kept(&img) {
        eprintln!("make_file_disk: keeping the existing image (NIFE_KEEP_FILE_DISK)");
        return true;
    }
    let Some(tree) = stage_subtree() else {
        return false;
    };
    // The contents live in file_system_fixture, shared with the client and the fixture's readers.
    // The shared-frame witness's two files (milestone 599 (a frame per filesystem client channel),
    // provisional) have same-length names and distinct bodies, so a name substituted in the shared
    // page shows up as the wrong body.
    let root = std::path::Path::new(&tree);
    let files: [(&str, &[u8]); 4] = [
        (file_system_fixture::MOTD_NAME, file_system_fixture::MOTD),
        (
            file_system_fixture::SCRATCH_NAME,
            file_system_fixture::SCRATCH_PLACEHOLDER,
        ),
        (
            file_system_fixture::SHARED_VICTIM_NAME,
            file_system_fixture::SHARED_VICTIM_BODY,
        ),
        (
            file_system_fixture::SHARED_USURPER_NAME,
            file_system_fixture::SHARED_USURPER_BODY,
        ),
    ];
    for (name, body) in files {
        if let Err(e) = std::fs::write(root.join(name), body) {
            eprintln!("make_file_disk: cannot stage {name}: {e}");
            return false;
        }
    }
    if !(doc_store().is_some() && ext4_from_tree(&img, mebibytes, &tree)) {
        return false;
    }
    // **`NIFE_FILE_DISK_COPY=<path>` saves the image as built**, before any boot writes to it, so a
    // comparison can hand the same bytes to another system (milestone 1133 (filesystem operations
    // on one ext4 volume, through nife and through Linux)). Name: provisional.
    if let Some(copy) = std::env::var_os("NIFE_FILE_DISK_COPY")
        && let Err(e) = std::fs::copy(&img, &copy)
    {
        eprintln!("make_file_disk: cannot copy the image to {copy:?}: {e}");
        return false;
    }
    true
}

/// Whether `NIFE_KEEP_FILE_DISK` asks to keep the file disk at `img`, and there is one to keep.
fn is_file_disk_kept(img: &str) -> bool {
    std::env::var_os("NIFE_KEEP_FILE_DISK").is_some() && std::path::Path::new(img).exists()
}

/// **Where `script/swish-check` finds a package to install** (milestone 198 (a package manager)
/// rung 3a's installer): the file `jig install` names, typed from inside `downloads` (milestone
/// 809), relative to the image root. The name
/// is not the package's: the installer reads the stem out of the header, which is the point of
/// this being a plain file a person pointed at. Provisional; standing in for a download.
///
/// It is `uptime`'s package, which the image also carries, so since DECISIONS
/// §229 (how a bare name reaches an installed program) the gate types it to prove install refuses
/// an image program's name;
/// [`DOWNLOADED_NOTELESS`] is what it installs.
pub(crate) const DOWNLOADED_PACKAGE: &str = "downloads/uptime.nifepkg";

/// **The same package with one byte flipped halfway through**, which the image's catalogue must
/// refuse before anything is written.
pub(crate) const TAMPERED_PACKAGE: &str = "downloads/tampered.nifepkg";

/// **`noteless`'s package, the one every leg installs from the disk** (milestone 47 (navigation and
/// naming)'s bare-name lane). It took that job from [`DOWNLOADED_PACKAGE`] when DECISIONS §229
/// (2026-09-27) refused a package named after an image program; `uptime`'s file stays, for
/// the line proving that refusal. Provisional.
pub(crate) const DOWNLOADED_NOTELESS: &str = "downloads/noteless.nifepkg";

/// **`greeting` at 0.2.0, the second version, on the disk for every leg** (milestone 614 (two
/// installed versions of one program, each runnable, and a caller granted the one it needs)): the
/// recipe-built package whose member is `greeting_v2`'s bytes under the name `greeting`, so its
/// digest differs from 0.1.0's and the table can hold both. Provisional name (the constant's and
/// the path's).
///
/// The version is a directory because the shell types a component of at most sixteen bytes
/// (`grant_plan`'s `MAXIMUM_NAME_BYTES`, the grant wire's width), and `greeting-0.2.0.nifepkg` is
/// twenty-two. The name stays inside the wire rather than the wire growing, as the install path
/// (`packages/greeting/0.2.0/greeting`) and the 614 block's BUGS already do.
pub(crate) const DOWNLOADED_GREETING_0_2_0: &str = "downloads/0.2.0/greeting.nifepkg";

/// **`duet`'s package, on the disk for every leg** (milestone 919 (a package carries several
/// programs)): two programs, `alto` and `tenor`, neither named after the package. Provisional
/// name (the constant's and the path's).
pub(crate) const DOWNLOADED_DUET: &str = "downloads/duet.nifepkg";

/// **`solo`'s package, on the disk for every leg** (milestone 919): `alto` again, in a second
/// package, which is refused while `duet` holds the name. Provisional name.
pub(crate) const DOWNLOADED_SOLO: &str = "downloads/solo.nifepkg";

/// **`dialer`'s package, on the disk for every leg** (milestone 892 (a std program at the prompt
/// holds the network and a resolver)): a program whose note asks for the network, which no owner
/// granted, so it is refused once installed. Provisional name.
pub(crate) const DOWNLOADED_DIALER: &str = "downloads/dialer.nifepkg";

/// **`servant`'s package, on the disk for every leg** (milestone 911 (scripted installs grant
/// only what the owner's approval file allows)): a program whose note asks to run as a service.
/// Provisional name.
pub(crate) const DOWNLOADED_SERVANT: &str = "downloads/servant.nifepkg";

/// **`seeker`'s package and its 0.2.0, on the disk for every leg** (milestone 911): the program
/// the approval file's entry allows, and the second version whose note asks one zone more, which
/// the subset test refuses. Provisional names.
pub(crate) const DOWNLOADED_SEEKER: &str = "downloads/seeker.nifepkg";
pub(crate) const DOWNLOADED_SEEKER_0_2_0: &str = "downloads/0.2.0/seeker.nifepkg";

/// **The approval files, on the disk for every leg** (milestone 911): the owner's file the
/// console's `--approved` and `jig approve` read, the same file edited (the same approval name,
/// one zone more allowed, which a re-approve takes), and the second approval the
/// rollback-leaves-approvals row makes after the generation it must survive. Provisional names.
pub(crate) const APPROVAL_FILE: &str = "downloads/lab-runner.toml";
pub(crate) const APPROVAL_FILE_EDITED: &str = "downloads/lab-runner-edited.toml";
pub(crate) const APPROVAL_FILE_RUNNER: &str = "downloads/runner.toml";

/// **`reach`'s package, on the disk when `std_exerciser` was built** (milestone 892): a `std`
/// program whose note asks for the network and the zone `nife.test`, which the gate installs
/// answering yes and then runs holding both. Provisional name.
pub(crate) const DOWNLOADED_REACH: &str = "downloads/reach.nifepkg";

/// **What the gate's package source serves this architecture** (milestone 198 rung 3a's fetch):
/// `helpers/package-http-peer` reads `NIFE_PACKAGE_SOURCE`, and `script/swish-check` points it here,
/// one directory per architecture so two legs never share one. It holds `greeting`'s package as the
/// archive build wrote it, and `uptime`'s under its genuine name with the same tampering as
/// [`TAMPERED_PACKAGE`]: a lying mirror, which the catalogue must catch.
pub(crate) fn package_source_dir(architecture: &str) -> std::path::PathBuf {
    workspace_root().join(format!("target/package-source-{architecture}"))
}

/// **And a real program that nothing installed**: `unreachable_network_witness`, stripped, which
/// is in no activation generation. It is milestone 202 (every confinement test is a ritual until
/// somebody breaks the confinement)'s unvouched-child fixture: run on §219 (how the shell names an installed program to the spawner)'s gate D2, it probes the
/// process domain, entropy and the network and lists the slots it holds.
pub(crate) const INSTALLED_UNVOUCHED: &str = "installed/unvouched";

/// **Bytes nobody vouched for whose manifest note asks for an argument** (milestone 597 (a program
/// carries its manifest in an ELF note), provisional): `least_authority_demo`, stripped. Unvouched
/// bytes may hold only what the D2 ruling names, and an argument is a designation the line would
/// have to make, so `script/swish-check` types it with one and the progenitor must refuse it. Its
/// own name is [`INSTALLED_LEAST_AUTHORITY_DEMO`]'s; this one predates names over sixteen bytes and
/// milestone 597's record cites it.
pub(crate) const INSTALLED_ASKS_AN_ARGUMENT: &str = "installed/asks-an-arg";

/// **The same bytes under the program's own name** (milestone 946 (a granted file name can be
/// longer than sixteen bytes)): `least_authority_demo` is twenty bytes, which a path's last
/// component may now be, so `script/swish-check` runs it by this path and the shell opens it, reads
/// its note and sends it, leaving the verdict to the progenitor. Provisional.
pub(crate) const INSTALLED_LEAST_AUTHORITY_DEMO: &str = "installed/least_authority_demo";

/// **A program whose manifest note cannot be read** (milestone 597, provisional): the unvouched
/// witness again, with its note's version word set to one no reader knows. The shell must refuse it
/// at the prompt, before anything is sent, rather than run it as if it carried no note.
pub(crate) const INSTALLED_MALFORMED_NOTE: &str = "installed/malformed-note";
/// **A `std` program whose note says it hears words** (milestone 205 (how a foreign program is
/// told what to do)): `std_echo`, from the `std_exerciser` workspace, unvouched. Run by path, it is
/// an installed foreign program told what to do, which is the shape an installed `rg` will have.
/// Written only if `cargo xtask std-exerciser` built it, which `script/test` does; the gate skips
/// its lines otherwise, as it skips `std_exerciser`'s. Provisional.
pub(crate) const INSTALLED_STD_ECHO: &str = "installed/std-echo";
/// **A copy of `jig`, unvouched** (milestone 809 (the package client becomes a program)): the same
/// bytes the image runs as `program_table::Program::Jig`, run by path, so endowed from the note they
/// carry under §219's unvouched rule and holding no installer endpoint. `script/swish-check` runs
/// it to show a program without the installer grant is refused. Written whenever `jig` was built,
/// which the gate requires. Provisional.
pub(crate) const INSTALLED_JIG: &str = "installed/jig";
/// **A `std` program that reads what its words name** (milestone 205's designation half):
/// `std_grep`, from the same workspace, unvouched, so every word it is granted is read-only.
/// Written only if it was built, as [`INSTALLED_STD_ECHO`] is. Provisional.
pub(crate) const INSTALLED_STD_GREP: &str = "installed/std-grep";
/// **Unmodified `ripgrep`, run by path** (milestone 595 (the shell runs a `std` program)): the
/// program member of basalt's published package, which links the note `cargo xtask foreign-note`
/// writes, so it runs by path as an unvouched `std` program that hears its words. Written only when
/// `crate::basalt::ripgrep_elf` exists, which `script/ci-build`'s `swish-check` rows arrange by
/// running `cargo xtask basalt-fetch` first. The same check also installs the package with `jig`
/// (milestone 810). Provisional.
pub(crate) const INSTALLED_RIPGREP: &str = "installed/rg";

/// **`std_echo` as large as `ripgrep`** (milestone 595 (the shell runs a `std` program), 2026-09-27,
/// provisional): its bytes followed by zeros to [`LARGE_IMAGE_BYTES`]. `rg` is in CI only in
/// `swish-check` (since 2026-10-08 UTC; the kernel suite still skips it), and this predates that: it
/// is what proves an image of its size travels from the prompt: past the old 64-page
/// cap, across the shell's 2 MiB page-table spans, through the shell's staging, and into a region
/// sized from its length. A loader reads an ELF through its program headers, so bytes past the
/// last segment are carried, hashed and ignored. What it does not prove is a segment that large;
/// the kernel harness already loads `rg` itself (`kernel/src/user/ripgrep_tests.rs`).
pub(crate) const INSTALLED_STD_ECHO_LARGE: &str = "installed/std-echo-large";

/// How large [`INSTALLED_STD_ECHO_LARGE`] is: 3 MiB, 768 pages, about `rg` 14.1.1's image
/// (`notes/ripgrep-on-nife.md`).
const LARGE_IMAGE_BYTES: usize = 3 * 1024 * 1024;

/// **`std_echo` past the bound an image had before** (the image-bound ruling of 2026-12-09 UTC):
/// its bytes followed by zeros to [`HUGE_IMAGE_BYTES`], above the 4 MiB the spawn contract
/// published and under the progenitor's build ceiling. `script/swish-check` runs it on its one boot
/// with 1 GiB of memory, which proves the shell's window, its staging across more page-table spans
/// and the progenitor's frame views all reach past 4 MiB. The padding is hashed and dropped, as
/// [`INSTALLED_STD_ECHO_LARGE`]'s is, so a segment that large is still the kernel harness's to
/// prove.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/spawn-image-ceiling.
pub(crate) const INSTALLED_STD_ECHO_HUGE: &str = "installed/std-echo-huge";

/// How large [`INSTALLED_STD_ECHO_HUGE`] is: 6 MiB, 1,536 pages.
const HUGE_IMAGE_BYTES: usize = 6 * 1024 * 1024;

/// **`std_echo` as wide as the shell's image window** (the growth-margin ruling of 2026-12-12 UTC,
/// provisional): its bytes followed by zeros to [`WINDOW_IMAGE_BYTES`]. The shell is built in the
/// progenitor's root, which pays for every page the shell maps, and staging this image maps the
/// whole window at once. `script/swish-check --window-image` seeds it, and runs it on its boot
/// with 1 GiB, so a growth margin
/// (`program_table::root_growth::ROOT_GROWTH_MARGIN_PAGES`) too small for the shell's window
/// fails that line with the shell's refusal instead of passing.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
pub(crate) const INSTALLED_STD_ECHO_WINDOW: &str = "installed/std-echo-window";

/// How large [`INSTALLED_STD_ECHO_WINDOW`] is: the shell's whole image window, 64 MiB.
const WINDOW_IMAGE_BYTES: usize = (program_table::root_growth::SHELL_IMAGE_WINDOW_PAGES
    * program_table::spawn_protocol::IMAGE_PAGE) as usize;

/// **`std_echo` whose last loadable segment asks [`WIDE_SEGMENT_EXTRA_BYTES`] more memory than its
/// file holds** (the image-bound ruling of 2026-12-09 UTC: the caller pays). The shell sizes the
/// region it holds for an image from the file's length, so that `.bss` does not fit, and the
/// progenitor refuses the spawn as one the held region could not hold. `script/swish-check` runs it
/// on its first boot.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/spawn-image-ceiling.
pub(crate) const INSTALLED_STD_ECHO_WIDE: &str = "installed/std-echo-wide";

/// How much [`INSTALLED_STD_ECHO_WIDE`]'s last loadable segment grows in memory: 32 MiB, far past
/// any region the shell sizes for a file of its length, and well inside the image band.
const WIDE_SEGMENT_EXTRA_BYTES: u64 = 32 * 1024 * 1024;

/// **Where the shell stands to search [`RIPGREP_CORPUS`]**: a directory at the image root holding
/// it. The shell builds a caretaker for a word only by descending into a directory, so at `/` it
/// refuses to grant a word at all ("`cd` into one first", found 2026-10-07 on aarch64); the line
/// is typed after `cd` here. Provisional.
pub(crate) const RIPGREP_WALK_HOME: &str = "search";

/// **The tree `rg` walks at the prompt** (milestone 121 (`ripgrep`: enumeration as a capability),
/// calef's 2026-10-07 ruling on fatal risk 1): every file `git ls-files crates` names, copied under
/// `/search/crates`. Hundreds of files in a few hundred nested directories, Rust, TOML, patches
/// and binary device trees, which is the walk `rg` was chosen to exercise. Before this it searched
/// one file in one directory at the prompt. Written only beside [`INSTALLED_RIPGREP`], since
/// nothing else reads it. Provisional.
pub(crate) const RIPGREP_CORPUS: &str = "crates";

/// **What `rg` looks for in [`RIPGREP_CORPUS`]**: about 350 lines in about 140 files on
/// 2026-10-07, spread across the tree because every crate with a `BUGS` section has one. The count
/// moves with the tree; the gate never states it, it compares against the host's answer.
pub(crate) const RIPGREP_WALK_PATTERN: &str = "BUGS";

/// **What real `rg` on the host printed for [`RIPGREP_WALK_PATTERN`] over [`RIPGREP_CORPUS`]**,
/// written when the corpus is staged and read by `script/swish-check` to compare the prompt's answer
/// line for line. One file for every architecture, since the corpus is the same bytes on each.
pub(crate) fn ripgrep_walk_expected() -> std::path::PathBuf {
    workspace_root().join("target/ripgrep-walk-expected.txt")
}

/// **The host `rg` the expected set comes from**: ripgrep's own 14.1.1 build for this host, which
/// `cargo xtask basalt-fetch` fetches by SHA-256, the same version the guest runs. Failing that,
/// whatever `rg` is on `PATH`, whose version the staging line prints so a mismatch between versions
/// is visible rather than silent.
fn host_ripgrep() -> String {
    let built = crate::basalt::host_ripgrep();
    if built.exists() {
        built.display().to_string()
    } else {
        "rg".to_string()
    }
}

/// Stage [`RIPGREP_CORPUS`] under `tree` and write [`ripgrep_walk_expected`] by running the host's
/// `rg` over it, returning a sentence for the log.
///
/// The host run stands in [`RIPGREP_WALK_HOME`] and names [`RIPGREP_CORPUS`], exactly as the line
/// typed at the prompt does, so the paths it prints are the guest's. `--no-config` keeps a person's `RIPGREP_CONFIG_PATH`
/// out of it, and `--no-ignore-parent` keeps this worktree's `.gitignore` (which ignores `target/`,
/// where the copy lives) from hiding what the guest, which has no repository, will search. Neither
/// flag is typed at the prompt: they make the host see what the guest sees, not the other way round.
fn stage_ripgrep_corpus(tree: &std::path::Path) -> Result<String, String> {
    let root = workspace_root();
    let listed = std::process::Command::new("git")
        .args(["ls-files", "-z", "crates"])
        .current_dir(&root)
        .output()
        .map_err(|e| format!("git ls-files crates: {e}"))?;
    if !listed.status.success() {
        return Err("git ls-files crates failed".into());
    }
    let home = tree.join(RIPGREP_WALK_HOME);
    let corpus = home.join(RIPGREP_CORPUS);
    let (mut files, mut bytes) = (0usize, 0u64);
    let mut dirs = std::collections::BTreeSet::new();
    for path in listed.stdout.split(|b| *b == 0).filter(|p| !p.is_empty()) {
        let path = std::str::from_utf8(path).map_err(|e| format!("a path under crates/: {e}"))?;
        let Some(inner) = path.strip_prefix("crates/") else {
            continue;
        };
        let from = root.join(path);
        // A file deleted in the working tree but not yet from the index is listed and absent.
        if !from.is_file() {
            continue;
        }
        let to = corpus.join(inner);
        let parent = to.parent().expect("a file under corpus/ has a parent");
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        bytes += std::fs::copy(&from, &to).map_err(|e| format!("{}: {e}", from.display()))?;
        files += 1;
        let mut up = std::path::Path::new(inner).parent();
        while let Some(dir) = up.filter(|d| !d.as_os_str().is_empty()) {
            dirs.insert(dir.to_path_buf());
            up = dir.parent();
        }
    }
    let rg = host_ripgrep();
    let version = std::process::Command::new(&rg)
        .arg("--version")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.lines().next().map(str::to_string))
        .ok_or_else(|| {
            format!(
                "no host `rg` to compute the expected matches with ({rg}); \
                 `cargo xtask basalt-fetch` fetches one"
            )
        })?;
    let out = std::process::Command::new(&rg)
        .args([
            "--no-config",
            "--no-ignore-parent",
            RIPGREP_WALK_PATTERN,
            RIPGREP_CORPUS,
        ])
        .current_dir(&home)
        .output()
        .map_err(|e| format!("{rg}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "host `{rg}` over {RIPGREP_CORPUS} exited {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let expected = ripgrep_walk_expected();
    std::fs::write(&expected, &out.stdout).map_err(|e| format!("{}: {e}", expected.display()))?;
    let matches = out.stdout.iter().filter(|b| **b == b'\n').count();
    Ok(format!(
        "/{RIPGREP_WALK_HOME}/{RIPGREP_CORPUS}: {files} files in {} directories, {bytes} bytes; host {version} finds \
         {matches} lines for `{RIPGREP_WALK_PATTERN}` ({})",
        dirs.len() + 1,
        expected.display()
    ))
}

/// **`bytes`, a little-endian 64-bit ELF, with its highest loadable segment's memory size grown
/// by `extra`**, for [`INSTALLED_STD_ECHO_WIDE`]. The file bytes are unchanged, so the segment's
/// tail is `.bss` the loader must zero.
fn with_last_segment_grown(bytes: &[u8], extra: u64) -> Result<Vec<u8>, String> {
    let word = |at: usize, width: usize| -> Result<u64, String> {
        let field = bytes
            .get(at..at + width)
            .ok_or_else(|| format!("std_echo ends inside its ELF headers, at {at}"))?;
        let mut le = [0u8; 8];
        le[..width].copy_from_slice(field);
        Ok(u64::from_le_bytes(le))
    };
    if bytes.get(..6) != Some(b"\x7fELF\x02\x01".as_slice()) {
        return Err("std_echo is not a little-endian 64-bit ELF".into());
    }
    let table = word(0x20, 8)? as usize;
    let entry_bytes = word(0x36, 2)? as usize;
    let entries = word(0x38, 2)? as usize;
    const LOAD: u64 = 1;
    let mut highest: Option<(u64, usize)> = None;
    for index in 0..entries {
        let at = table + index * entry_bytes;
        if word(at, 4)? == LOAD {
            let address = word(at + 16, 8)?;
            if highest.is_none_or(|(a, _)| address > a) {
                highest = Some((address, at));
            }
        }
    }
    let (_, at) = highest.ok_or("std_echo has no loadable segment")?;
    let grown = word(at + 40, 8)? + extra;
    let mut out = bytes.to_vec();
    out[at + 40..at + 48].copy_from_slice(&grown.to_le_bytes());
    Ok(out)
}

/// **`bytes` with its one manifest note's version word replaced by `version`**, for
/// [`INSTALLED_MALFORMED_NOTE`]. The note is found by its header and owner, which
/// `moho_abi::capability_manifest_note::Note::of` writes for every manifest; exactly one must be present, or the fixture
/// would prove nothing.
fn with_note_version(bytes: &[u8], version: u32) -> Result<Vec<u8>, String> {
    let mut head = Vec::new();
    head.extend_from_slice(
        &((moho_abi::capability_manifest_note::OWNER.len() + 1) as u32).to_le_bytes(),
    );
    head.extend_from_slice(
        &(moho_abi::capability_manifest_note::DESCRIPTOR_BYTES as u32).to_le_bytes(),
    );
    head.extend_from_slice(&moho_abi::capability_manifest_note::MANIFEST.to_le_bytes());
    head.extend_from_slice(b"nife\0\0\0\0");
    let at: Vec<usize> = bytes
        .windows(head.len())
        .enumerate()
        .filter(|(_, w)| *w == head.as_slice())
        .map(|(i, _)| i)
        .collect();
    let [at] = at[..] else {
        return Err(format!(
            "expected one manifest note to corrupt, found {}",
            at.len()
        ));
    };
    let mut out = bytes.to_vec();
    let v = at + head.len();
    out[v..v + 4].copy_from_slice(&version.to_le_bytes());
    Ok(out)
}

/// **Put a package on the RedoxFS image for the target to install** (milestone 198 rung 3a). Copies
/// the package the archive build just made for `architecture` (`<packages>/<stem>.nifepkg`, the
/// same bytes whose digest it packed into the image's catalogue) to [`DOWNLOADED_PACKAGE`], a
/// tampered copy to [`TAMPERED_PACKAGE`], and an unvouched program to [`INSTALLED_UNVOUCHED`].
///
/// `packages` is where the test recipes' packages are: `target/packages` for the tree's image, or
/// for a composed one the copies `base-image` left beside it (`base_image::RECIPES`), so the disk
/// of a composed image carries only bytes a package build made (milestone 909 (basalt composes the
/// bootable image from its packages)). The programs run by path come from the `run-by-path`
/// packages there, and `jig`'s copy from the archive the leg boots ([`SeededPrograms`]).
///
/// **It installs nothing.** Until 2026-09-26 this wrote `activation/` and the program itself,
/// standing in for an installer; the installer now exists on the target (`package install`), and a
/// fresh disk has no installed-programs table at all. The one stand-in left is the download: the booted
/// system's network reaches no package source yet, so the file arrives with the disk. Run after
/// the archive build, whose outputs it reads, and before the boot. `archive` is the archive the
/// leg boots, the tree's or a composed one.
pub(crate) fn seed_installed(
    architecture: &str,
    archive: &str,
    packages: &std::path::Path,
    window_image: bool,
) -> bool {
    let img = file_disk_path();
    if is_file_disk_kept(&img) {
        eprintln!(
            "seed_installed ({architecture}): keeping the existing image (NIFE_KEEP_FILE_DISK)"
        );
        return true;
    }
    let seeded = stage_installed(architecture, archive, packages, window_image).and_then(|seed| {
        let tree = file_disk_tree();
        merge_tree(std::path::Path::new(&seed), &tree)?;
        let bytes = std::fs::metadata(&img)
            .map_err(|e| format!("{img}: {e}; make_file_disk writes it first"))?
            .len();
        Ok((tree, (bytes >> 20).to_string()))
    });
    match seeded {
        Ok((tree, mebibytes)) => ext4_from_tree(&img, &mebibytes, &tree.display().to_string()),
        Err(complaint) => {
            eprintln!("seed_installed ({architecture}): {complaint}");
            false
        }
    }
}

/// **Copy every directory, file and symbolic link under `from` into `into`**, beside what is
/// there, replacing a file of the same name. A link is copied as a link. Refuses any other kind
/// of file, and a name that is a directory on one side and not on the other.
fn merge_tree(from: &std::path::Path, into: &std::path::Path) -> Result<(), String> {
    std::fs::create_dir_all(into).map_err(|e| format!("{}: {e}", into.display()))?;
    let entries = std::fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", from.display()))?;
        let (source, target) = (entry.path(), into.join(entry.file_name()));
        let kind = entry
            .file_type()
            .map_err(|e| format!("{}: {e}", source.display()))?;
        if kind.is_dir() {
            merge_tree(&source, &target)?;
        } else if kind.is_symlink() {
            let link =
                std::fs::read_link(&source).map_err(|e| format!("{}: {e}", source.display()))?;
            let _ = std::fs::remove_file(&target);
            std::os::unix::fs::symlink(link, &target)
                .map_err(|e| format!("{}: {e}", target.display()))?;
        } else if kind.is_file() {
            std::fs::copy(&source, &target)
                .map_err(|e| format!("{} to {}: {e}", source.display(), target.display()))?;
        } else {
            return Err(format!(
                "{} is not a directory, file or link",
                source.display()
            ));
        }
    }
    Ok(())
}

fn stage_installed(
    architecture: &str,
    archive: &str,
    packages: &std::path::Path,
    window_image: bool,
) -> Result<String, String> {
    let root = workspace_root();
    let stem = format!("uptime-0.1.0-{architecture}");
    let (package, tampered) = genuine_and_tampered(packages, &stem)?;
    let (archive, image) = image_lacking_the_packages(archive)?;
    let programs = SeededPrograms::read(packages, architecture, &archive, &image)?;

    // `greeting`, the package whose program no image carries: to the gate's package source, with
    // the lying `uptime`. Every leg fetches it (x86_64 since 2026-10-05, over the `e1000e`).
    let greeting_stem = format!("greeting-0.1.0-{architecture}");
    let greeting = read_built_package(packages, &greeting_stem)?;
    let noteless_stem = format!("noteless-0.1.0-{architecture}");
    let noteless = read_built_package(packages, &noteless_stem)?;
    // The second version, whose member bytes differ from 0.1.0's (milestone 614): the row it
    // makes is a second digest, which is the whole point.
    let greeting_v2_stem = format!("greeting-0.2.0-{architecture}");
    let greeting_v2 = read_built_package(packages, &greeting_v2_stem)?;
    // Two packages with several programs between them (milestone 919), one name in common.
    let duet = read_built_package(packages, &format!("duet-0.1.0-{architecture}"))?;
    let solo = read_built_package(packages, &format!("solo-0.1.0-{architecture}"))?;
    let dialer = read_built_package(packages, &format!("dialer-0.1.0-{architecture}"))?;
    // Built only beside `std_exerciser` (`package::Source::StdProgram`); its lines go with it.
    let reach_stem = format!("reach-0.1.0-{architecture}");
    let reach = if packages.join(format!("{reach_stem}.nifepkg")).exists() {
        Some(read_built_package(packages, &reach_stem)?)
    } else {
        None
    };
    // The approval files' packages (milestone 911 (scripted installs grant only what the owner's
    // approval file allows)): the service ask, the zones ask at two versions.
    let servant = read_built_package(packages, &format!("servant-0.1.0-{architecture}"))?;
    let seeker = read_built_package(packages, &format!("seeker-0.1.0-{architecture}"))?;
    let seeker_v2 = read_built_package(packages, &format!("seeker-0.2.0-{architecture}"))?;

    let source = package_source_dir(architecture);
    let _ = std::fs::remove_dir_all(&source);
    std::fs::create_dir_all(&source).map_err(|e| format!("{}: {e}", source.display()))?;
    std::fs::write(source.join(format!("{greeting_stem}.nifepkg")), &greeting)
        .map_err(|e| format!("{}: {e}", source.display()))?;
    std::fs::write(source.join(format!("{stem}.nifepkg")), &tampered)
        .map_err(|e| format!("{}: {e}", source.display()))?;
    let (indexed_stem, said) = stage_index(&source, architecture, &greeting, &package)?;
    // **And the image's catalog must not name it**, or installing it would prove nothing about the
    // index copy: the same claim as the archive check, about the catalog this time.
    let fs = nifefs::Fs::parse(&image).map_err(|e| format!("{archive} does not parse: {e:?}"))?;
    let image_catalog = fs
        .read(package_archive::CATALOG)
        .map(String::from_utf8_lossy)
        .unwrap_or_default();
    if image_catalog
        .lines()
        .any(|l| l.split(' ').next() == Some(indexed_stem.as_str()))
    {
        return Err(format!(
            "{archive}'s catalog names {indexed_stem}, so installing it would prove nothing about \
             the index copy"
        ));
    }

    let tree = root.join("target/file-disk-seed");
    let _ = std::fs::remove_dir_all(&tree);
    write_seed_file(tree.join(DOWNLOADED_PACKAGE), &package)?;
    write_seed_file(tree.join(TAMPERED_PACKAGE), &tampered)?;
    programs.write(architecture, &tree, window_image)?;
    // **A page for `mdr` to render inside a child** (nifeos/nife#4824, J9): `swish -c 'mdr README.md
    // | wc'` opens this from the root, and the two lines reflow to `1 4 26`. The 24 bytes are what
    // `gate.txt` holds; `mdr` renders them to one line, four words and 26 bytes with its two bytes
    // of indent. Seeded only here, never by `make_file_disk_of`.
    write_seed_file(tree.join("README.md"), b"hello world\nhello world\n")?;
    write_seed_file(tree.join(DOWNLOADED_NOTELESS), &noteless)?;
    write_seed_file(tree.join(DOWNLOADED_GREETING_0_2_0), &greeting_v2)?;
    write_seed_file(tree.join(DOWNLOADED_DUET), &duet)?;
    write_seed_file(tree.join(DOWNLOADED_SOLO), &solo)?;
    write_seed_file(tree.join(DOWNLOADED_DIALER), &dialer)?;
    if let Some(reach) = &reach {
        write_seed_file(tree.join(DOWNLOADED_REACH), reach)?;
    }
    write_seed_file(tree.join(DOWNLOADED_SERVANT), &servant)?;
    write_seed_file(tree.join(DOWNLOADED_SEEKER), &seeker)?;
    write_seed_file(tree.join(DOWNLOADED_SEEKER_0_2_0), &seeker_v2)?;
    write_seed_file(
        tree.join(APPROVAL_FILE),
        approval_file_text(false).as_bytes(),
    )?;
    write_seed_file(
        tree.join(APPROVAL_FILE_EDITED),
        approval_file_text(true).as_bytes(),
    )?;
    write_seed_file(
        tree.join(APPROVAL_FILE_RUNNER),
        runner_file_text().as_bytes(),
    )?;
    eprintln!(
        "seed_installed ({architecture}): {stem} ({} bytes, digest {}) at {DOWNLOADED_PACKAGE}, \
         a tampered copy, {noteless_stem} at \
         {DOWNLOADED_NOTELESS}, {greeting_v2_stem} at {DOWNLOADED_GREETING_0_2_0}, duet at \
         {DOWNLOADED_DUET}, solo at {DOWNLOADED_SOLO}, dialer at {DOWNLOADED_DIALER}, servant at \
         {DOWNLOADED_SERVANT}, seeker at {DOWNLOADED_SEEKER}, and three approval files; \
         no installed-programs table. The package source at {} serves {greeting_stem} \
         and a lying {stem}",
        package.len(),
        String::from_utf8_lossy(&measured_boot::digest_text(&package_archive::sha256(
            &package
        ))),
        source.display(),
    );
    eprintln!("seed_installed ({architecture}): {said}; {indexed_stem} is the index's alone");
    Ok(tree.display().to_string())
}

/// **The approval files the gate seeds**, the owner's own text (milestone 911 (scripted installs
/// grant only what the owner's approval file allows)). `lab-runner` bounds every package the live
/// generation holds when the gate reaches its approvals topic, so a delegated rollback to a
/// generation within it is possible: the ask-free fixtures' entries bound their presence, and the
/// two policy answers are the file's to carry. The edited file is the same approval name with one
/// zone more allowed, which is what a re-approve takes and what the unedited store refuses.
fn approval_file_text(edited: bool) -> String {
    let zones = if edited {
        "[\"example.net\", \"nife.test\"]"
    } else {
        "[\"nife.test\"]"
    };
    format!(
        "approval = \"lab-runner\"\n\n\
         [package.greeting]\nupdate = true\nremove = true\n\n\
         [package.hackbench]\nupdate = true\nremove = true\n\n\
         [package.ioping]\nupdate = true\nremove = true\n\n\
         [package.noteless]\nupdate = true\nremove = true\n\n\
         [package.rg]\nupdate = true\nremove = true\n\n\
         [package.seeker]\nnetwork = true\nzones = {zones}\nupdate = true\nremove = false\n\n\
         [package.servant]\nservice = true\nupdate = false\nremove = false\n\n\
         [package.sqlite]\nupdate = true\nremove = true\n"
    )
}

/// **The second approval file**, `runner`, which the gate stores late: an approval made after the
/// generation a later rollback restores, which the rollback must leave alone (milestone 911,
/// Done-when 8). It allows `servant`, and allows its update, so a delegated install of the
/// installed bytes passes under it.
fn runner_file_text() -> String {
    "approval = \"runner\"\n\n\
     [package.servant]\nservice = true\nupdate = true\nremove = true\n"
        .to_string()
}

/// The package a package build wrote as `<packages>/<stem>.nifepkg`: the tree's archive build, or
/// for a composed image the build whose packages `base-image` composed from.
fn read_built_package(packages: &std::path::Path, stem: &str) -> Result<Vec<u8>, String> {
    let built = packages.join(format!("{stem}.nifepkg"));
    std::fs::read(&built).map_err(|e| {
        format!(
            "could not read {} (a test build of the packages writes it): {e}",
            built.display()
        )
    })
}

/// **Member `name` of package `stem` in `packages`**, or `None` when the package is not there
/// (a `std` recipe the tree did not build is left out, and its lines are skipped). A package that
/// is there and cannot be read, or lacks the member, is refused. Name: provisional, minted
/// 2026-12-02 (UTC) by lane/909-recipe-packages-from-basalt.
fn package_member(
    packages: &std::path::Path,
    stem: &str,
    name: &str,
) -> Result<Option<Vec<u8>>, String> {
    if !packages.join(format!("{stem}.nifepkg")).exists() {
        return Ok(None);
    }
    let bytes = read_built_package(packages, stem)?;
    let parsed = package_archive::Package::parse(&bytes)
        .map_err(|e| format!("{stem} does not parse: {e:?}"))?;
    parsed
        .read(name)
        .map(|member| Some(member.to_vec()))
        .ok_or_else(|| format!("{stem} carries no `{name}` member"))
}

/// **The genuine `uptime` package `stem` names, and a tampered copy of it.**
fn genuine_and_tampered(
    packages: &std::path::Path,
    stem: &str,
) -> Result<(Vec<u8>, Vec<u8>), String> {
    let built = packages.join(format!("{stem}.nifepkg"));
    let package = read_built_package(packages, stem)?;
    // Checked here with the target's own parser so a seed that could never install says so on the
    // host, rather than as a refusal at the prompt that reads like the installer's fault.
    let parsed = package_archive::Package::parse(&package)
        .map_err(|e| format!("{} does not parse: {e:?}", built.display()))?;
    let (Some(index), Some(member)) = (parsed.index_of("uptime"), parsed.read("uptime")) else {
        return Err(format!("{} carries no uptime member", built.display()));
    };
    // **The tampered copy is consistent with itself**: one byte of the program flipped *and* the
    // table of contents' digest for it rewritten to match. So the only thing on the target that can
    // tell it from a genuine package is the image's catalogue, and the refusal at the prompt is that
    // check and no other. A plain flipped byte was the first cut, and falsifying the catalogue check
    // left the line green, because the member's own digest refused it instead (2026-09-26).
    let offset = member.as_ptr() as usize - package.as_ptr() as usize;
    let mut tampered = package.clone();
    tampered[offset + member.len() / 2] ^= 1;
    let digest = package_archive::sha256(&tampered[offset..offset + member.len()]);
    let at = package_archive::HEADER_LEN
        + index * package_archive::MEMBER_LEN
        + package_archive::NAME_LEN
        + 8;
    tampered[at..at + digest.len()].copy_from_slice(&digest);
    let reread = package_archive::Package::parse(&tampered)
        .map_err(|e| format!("the tampered copy does not parse: {e:?}"))?;
    if reread.verify().is_err() {
        return Err("the tampered copy is not consistent with itself".into());
    }
    Ok((package, tampered))
}

/// **The archive this leg boots, read and checked to carry none of the packaged-only fixtures**:
/// `greeting`, `noteless`, and `duet`'s `alto` and `tenor` (milestone 919).
///
/// The claim the prompt cannot check: the image does not carry them. None is a
/// `program_table::Program`, so the progenitor's image-name refusal (§229) cannot see them either way,
/// and only the archive can say. Read the archive this leg boots and refuse to seed if it has
/// any of them, since every line about them after that would prove nothing. Returns the
/// archive's path and bytes.
fn image_lacking_the_packages(archive: &str) -> Result<(String, Vec<u8>), String> {
    let archive = archive.to_string();
    let image = std::fs::read(&archive).map_err(|e| format!("could not read {archive}: {e}"))?;
    let fs = nifefs::Fs::parse(&image).map_err(|e| format!("{archive} does not parse: {e:?}"))?;
    for program in ["greeting", "noteless", "alto", "tenor"] {
        if fs.read(program).is_some() {
            return Err(format!(
                "{archive} carries `{program}`, so installing it would prove nothing about a \
                 program the image lacks (is it still `packaged_only` in fixtures/Cargo.toml?)"
            ));
        }
    }
    Ok((archive, image))
}

/// **The test recipe whose package carries the native programs the seed writes under
/// `installed/`** (`packages/run-by-path.recipe.toml`). Never installed. Name: provisional, minted
/// 2026-12-02 (UTC) by lane/909-recipe-packages-from-basalt.
pub(crate) const RUN_BY_PATH: &str = "run-by-path";

/// **And the one carrying the `std` programs** (`packages/run-by-path-std.recipe.toml`), built
/// only beside `std_exerciser`. Name: provisional, as [`RUN_BY_PATH`].
pub(crate) const RUN_BY_PATH_STD: &str = "run-by-path-std";

/// The one program the seed copies out of the boot archive rather than a package: `jig`, which
/// every image carries. `helpers/interface_declarations_check.py` reads this line. Name:
/// provisional, as [`RUN_BY_PATH`].
const SEEDED_FROM_ARCHIVE: &str = "jig";

/// **The programs the seed writes onto the disk outside any package**: three unvouched ones, and
/// the `std` programs, `jig` and `rg` the script's lines run by path when they were built.
struct SeededPrograms {
    unvouched: Vec<u8>,
    asks_an_argument: Vec<u8>,
    malformed: Vec<u8>,
    std_grep: Option<Vec<u8>>,
    ripgrep: Option<Vec<u8>>,
    jig: Vec<u8>,
    std_echo: Option<Vec<u8>>,
}

impl SeededPrograms {
    /// Read them: the native ones from the `run-by-path` package in `packages`, the `std` ones
    /// from `run-by-path-std` when the tree built it, `jig` from `image` (the archive the leg boots,
    /// read from `archive`), and `rg` from basalt's package. None is read from this checkout's
    /// build directories, so a composed image's disk carries only what a package build made
    /// (milestone 909 (basalt composes the bootable image from its packages)).
    fn read(
        packages: &std::path::Path,
        architecture: &str,
        archive: &str,
        image: &[u8],
    ) -> Result<Self, String> {
        let native = format!("{RUN_BY_PATH}-0.1.0-{architecture}");
        let required = |name: &str| {
            package_member(packages, &native, name)?.ok_or_else(|| {
                format!(
                    "could not read {}/{native}.nifepkg (a test build of the packages writes it)",
                    packages.display()
                )
            })
        };
        let unvouched = required("unreachable_network_witness")?;
        let malformed = with_note_version(&unvouched, 9)?;
        let asks_an_argument = required("least_authority_demo")?;
        let std_stem = format!("{RUN_BY_PATH_STD}-0.1.0-{architecture}");
        let std_grep = package_member(packages, &std_stem, "std_grep")?;
        let std_echo = package_member(packages, &std_stem, "std_echo")?;
        let fs =
            nifefs::Fs::parse(image).map_err(|e| format!("{archive} does not parse: {e:?}"))?;
        let jig = fs
            .read(SEEDED_FROM_ARCHIVE)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| {
                format!("{archive} carries no `{SEEDED_FROM_ARCHIVE}`, which every image carries")
            })?;
        let farm = format!("{architecture}-unknown-nife");
        let ripgrep = read_if_built(&crate::basalt::ripgrep_elf(&farm), "ripgrep")?;
        Ok(Self {
            unvouched,
            asks_an_argument,
            malformed,
            std_grep,
            ripgrep,
            jig,
            std_echo,
        })
    }

    /// Write each to its place under `tree`, and `rg`'s corpus beside `rg`.
    fn write(
        &self,
        architecture: &str,
        tree: &std::path::Path,
        window_image: bool,
    ) -> Result<(), String> {
        write_seed_file(tree.join(INSTALLED_UNVOUCHED), &self.unvouched)?;
        write_seed_file(
            tree.join(INSTALLED_ASKS_AN_ARGUMENT),
            &self.asks_an_argument,
        )?;
        write_seed_file(
            tree.join(INSTALLED_LEAST_AUTHORITY_DEMO),
            &self.asks_an_argument,
        )?;
        write_seed_file(tree.join(INSTALLED_MALFORMED_NOTE), &self.malformed)?;
        if let Some(bytes) = &self.std_echo {
            write_seed_file(tree.join(INSTALLED_STD_ECHO), bytes)?;
            let mut large = bytes.clone();
            large.resize(LARGE_IMAGE_BYTES.max(bytes.len()), 0);
            write_seed_file(tree.join(INSTALLED_STD_ECHO_LARGE), &large)?;
            large.resize(HUGE_IMAGE_BYTES.max(bytes.len()), 0);
            write_seed_file(tree.join(INSTALLED_STD_ECHO_HUGE), &large)?;
            if window_image {
                large.resize(WINDOW_IMAGE_BYTES.max(bytes.len()), 0);
                write_seed_file(tree.join(INSTALLED_STD_ECHO_WINDOW), &large)?;
            }
            write_seed_file(
                tree.join(INSTALLED_STD_ECHO_WIDE),
                &with_last_segment_grown(bytes, WIDE_SEGMENT_EXTRA_BYTES)?,
            )?;
        }
        if let Some(bytes) = &self.std_grep {
            write_seed_file(tree.join(INSTALLED_STD_GREP), bytes)?;
        }
        write_seed_file(tree.join(INSTALLED_JIG), &self.jig)?;
        if let Some(bytes) = &self.ripgrep {
            write_seed_file(tree.join(INSTALLED_RIPGREP), bytes)?;
            let said = stage_ripgrep_corpus(tree)?;
            eprintln!("seed_installed ({architecture}): {said}");
        }
        Ok(())
    }
}

/// Write `bytes` to `path` under the seed's tree, making its directory first.
fn write_seed_file(path: std::path::PathBuf, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

/// The stripped bytes of a farm program at `elf` if it was built, named `label` in an error.
fn read_if_built(elf: &std::path::Path, label: &str) -> Result<Option<Vec<u8>>, String> {
    elf.exists()
        .then(|| crate::inspect::read_stripped(&elf.display().to_string()))
        .transpose()
        .map_err(|e| format!("could not read {label}: {e}"))
}

/// **The index `helpers/tls-peer` serves this leg** (milestone 801 (packages over the internet)):
/// a `catalog` file in the package source, which the peer turns into the stand-in index, naming
/// `greeting` at 0.1.0, `uptime` at its genuine digest (the source holds the lying copy, so `jig`
/// must refuse it by the index's digest), and greeting at [`INDEXED_ONLY_VERSION`], a package the image's catalog does
/// not name, so only the index copy `jig update` writes can vouch for it at the installer.
///
/// That package is `greeting` 0.1.0's program with one byte after its last segment, which a loader
/// carries, hashes and ignores ([`INSTALLED_STD_ECHO_LARGE`]'s reason): it runs and prints what
/// 0.1.0 prints, and its digest is its own, so its activation row is not 0.1.0's. Returns its stem
/// and a sentence for the seed's report.
fn stage_index(
    source: &std::path::Path,
    architecture: &str,
    greeting: &[u8],
    uptime: &[u8],
) -> Result<(String, String), String> {
    let parsed = package_archive::Package::parse(greeting)
        .map_err(|e| format!("greeting's package does not parse: {e:?}"))?;
    let mut program = parsed
        .read("greeting")
        .ok_or("greeting's package carries no greeting member")?
        .to_vec();
    program.push(0);
    let members: [(&str, &[u8]); 1] = [("greeting", &program)];
    let attributes = package_archive::Attributes {
        name: "greeting",
        version: INDEXED_ONLY_VERSION,
        architecture,
    };
    let mut indexed = vec![0u8; package_archive::package_size(&members)];
    package_archive::write_package(&attributes, &members, &mut indexed)
        .map_err(|e| format!("could not write the index-only package: {e:?}"))?;
    let indexed_stem = format!("greeting-{INDEXED_ONLY_VERSION}-{architecture}");
    std::fs::write(source.join(format!("{indexed_stem}.nifepkg")), &indexed)
        .map_err(|e| format!("{}: {e}", source.display()))?;
    let line = |stem: String, bytes: &[u8]| {
        let digest = measured_boot::digest_text(&package_archive::sha256(bytes));
        format!("{stem} {}\n", String::from_utf8_lossy(&digest))
    };
    let catalog = [
        line(format!("greeting-0.1.0-{architecture}"), greeting),
        line(format!("uptime-0.1.0-{architecture}"), uptime),
        line(indexed_stem.clone(), &indexed),
        basalt_lines(source, architecture)?,
    ]
    .concat();
    std::fs::write(source.join("catalog"), &catalog)
        .map_err(|e| format!("{}: {e}", source.display()))?;
    Ok((
        indexed_stem,
        "helpers/tls-peer serves an index of greeting 0.1.0, uptime and greeting 0.3.0".into(),
    ))
}

/// **The environment variable naming a repository basalt built** (milestone 810 (`ripgrep` is
/// packaged in basalt and installed with `jig`)): a directory holding `rolling/metadata/stand-in-index`
/// and `rolling/targets/<stem>.nifepkg`, as basalt's package build writes it. basalt's own
/// `packages` workflow sets it to the repository it just built. Unset, the gates read the one
/// `cargo xtask basalt-fetch` writes from basalt's published packages (`crate::basalt`). Name:
/// provisional 2026-10-12 (UTC).
pub(crate) const BASALT_REPOSITORY: &str = "NIFE_BASALT_REPOSITORY";

/// This architecture's `<stem> <digest>` lines of basalt's repository (`crate::basalt::repository`),
/// with each package copied into `source`. Empty when there is none: no fetch ran and
/// [`BASALT_REPOSITORY`] names nothing.
fn basalt_lines(source: &std::path::Path, architecture: &str) -> Result<String, String> {
    let index_path = crate::basalt::repository_index();
    if !index_path.exists() {
        return Ok(String::new());
    }
    let repository = crate::basalt::repository();
    let text = std::fs::read_to_string(&index_path)
        .map_err(|e| format!("{}: {e}", index_path.display()))?;
    let index = package_index::Index::parse(&text)
        .map_err(|e| format!("{} has an unreadable line: {e:?}", index_path.display()))?;
    let mut lines = String::new();
    for entry in index.entries() {
        if !entry.stem.ends_with(&format!("-{architecture}")) {
            continue;
        }
        let file = format!("{}.nifepkg", entry.stem);
        std::fs::copy(
            repository.join("rolling/targets").join(&file),
            source.join(&file),
        )
        .map_err(|e| format!("basalt's {file}: {e}"))?;
        let digest = measured_boot::digest_text(&entry.digest);
        lines.push_str(&format!(
            "{} {}\n",
            entry.stem,
            String::from_utf8_lossy(&digest)
        ));
    }
    Ok(lines)
}

/// The version of the package only the index offers (milestone 801 (packages over the internet)),
/// which `script/swish-check` installs with `jig install greeting@0.3.0`. Provisional.
pub(crate) const INDEXED_ONLY_VERSION: &str = "0.3.0";

/// Stage milestone 47's subtree as a host directory and return its path, the file disk's root
/// ([`file_disk_tree`]), for `ext4_from_tree` to copy onto the volume.
///
/// The staging directory is rebuilt each time: a name left by an older fixture would fail the
/// post-run `ls /` check for an unrelated reason.
fn stage_subtree() -> Option<String> {
    use file_system_fixture::tree;
    let root = file_disk_tree();
    let _ = std::fs::remove_dir_all(&root);
    let sub = root.join(tree::SUB);
    let deeper = sub.join(tree::DEEPER);
    let other = root.join(tree::OTHER);
    // Milestone 47's `rm -r` tree, a sibling of `sub` so a capability to one is provably not a
    // capability to the other. `rm-keep` sits beside the doomed tree, inside the same grant: the
    // program could have removed it and does not, because nothing named it.
    let rmtree = root.join(tree::RMTREE);
    let doomed = rmtree.join(tree::RM_DOOMED);
    let nested = doomed.join(tree::RM_NESTED);
    // Milestone 47's globbing tree, a sibling of both. Two names the pattern matches and two it does
    // not, in one directory, so "the grant is what matched" is a claim about *which* names.
    let globset = root.join(tree::GLOBSET);
    let globdir = globset.join(tree::GLOB_DIRECTORY);
    // Milestone 109's batching tree, a sibling of the globbing one: eleven names one pattern
    // matches, which is more than a single grant can carry, so `xargs` has a real directory to
    // sweep at a real prompt. Its own directory rather than more files in `globset`, because the
    // globbing lane asserts that `gl-*.txt` matches exactly two names.
    let globmany = root.join(tree::GLOBMANY);
    // Milestone 50's redirection tree, a sibling of all of them: the witness shell writes files into
    // its root, and it needs somewhere those writes cannot be confused with another test's.
    let redir = root.join(tree::REDIRECTION);
    let mut ok = std::fs::create_dir_all(&globmany).is_ok()
        && std::fs::write(globmany.join(tree::MANY_MISS), tree::MANY_BODY).is_ok();
    for name in tree::MANY_NAMES {
        ok = ok && std::fs::write(globmany.join(name), tree::MANY_BODY).is_ok();
    }
    let ok = ok
        && std::fs::create_dir_all(&deeper).is_ok()
        && std::fs::create_dir_all(&other).is_ok()
        && std::fs::create_dir_all(&nested).is_ok()
        && std::fs::create_dir_all(&globdir).is_ok()
        && std::fs::create_dir_all(&redir).is_ok()
        && std::fs::write(redir.join(tree::REDIRECTION_ONE), tree::REDIRECTION_BODY).is_ok()
        && std::fs::write(redir.join(tree::REDIRECTION_TWO), tree::REDIRECTION_BODY).is_ok()
        && std::fs::write(globset.join(tree::GLOB_ONE), tree::GLOB_BODY).is_ok()
        && std::fs::write(globset.join(tree::GLOB_TWO), tree::GLOB_BODY).is_ok()
        && std::fs::write(globset.join(tree::GLOB_MISS), tree::GLOB_BODY).is_ok()
        && std::fs::write(globdir.join(tree::GLOB_INNER), tree::GLOB_BODY).is_ok()
        && std::fs::write(sub.join(tree::INNER), tree::INNER_BODY).is_ok()
        && std::fs::write(deeper.join(tree::LEAF), tree::LEAF_BODY).is_ok()
        && std::fs::write(other.join(tree::SECRET), tree::SECRET_BODY).is_ok()
        && std::fs::write(rmtree.join(tree::RM_KEEP), tree::RM_KEEP_BODY).is_ok()
        && std::fs::write(rmtree.join(tree::RM_SOLO), tree::RM_BODY).is_ok()
        && std::fs::write(doomed.join(tree::RM_ONE), tree::RM_BODY).is_ok()
        && std::fs::write(doomed.join(tree::RM_TWO), tree::RM_BODY).is_ok()
        && std::fs::write(nested.join(tree::RM_LEAF), tree::RM_BODY).is_ok();
    if !ok {
        eprintln!("make_file_disk: cannot stage the milestone-47 subtree");
        return None;
    }
    // Milestone 121 (`ripgrep` on nife: enumeration as a capability)'s priced tree, a sibling of
    // everything above and written by nothing after this: the walk pricing reads it through a grant
    // of its own, so its figures cannot depend on which test ran first. Staged by the same function
    // a host comparison stages it with. Milestone 835 (a C library, stage 1: files, clock and
    // memory)'s writable directory, empty: SQLite's `speedtest1` makes its database there.
    if std::fs::create_dir_all(root.join(c_program_fixture::ROOT)).is_err() {
        eprintln!("make_file_disk: cannot stage milestone 835's directory");
        return None;
    }
    let walk = root.join(file_system_fixture::walk::ROOT);
    if let Err(e) = walk_pricing::stage(&walk) {
        eprintln!("make_file_disk: cannot stage milestone 121's priced tree: {e}");
        return None;
    }
    // A listing must name a symbolic link as one, which `std_exerciser` checks.
    let link = root.join(file_system_fixture::LINK_NAME);
    if let Err(e) = std::os::unix::fs::symlink(file_system_fixture::MOTD_NAME, link) {
        eprintln!("make_file_disk: cannot stage the symbolic link: {e}");
        return None;
    }
    Some(root.display().to_string())
}

/// Where the **crash test's** RedoxFS image is written (milestone 37). The runners derive exactly
/// this name from `NIFE_DISK`, the way they derive the shared one.
pub(crate) fn crash_disk_path() -> String {
    workspace_root()
        .join("target/nifefs-redoxfs-crash.img")
        .display()
        .to_string()
}

/// Build the crash test's image: an empty filesystem with one file, `cut`, holding a known value.
///
/// **Its own disk, and regenerated every run, both deliberately** (milestone 37, DECISIONS §34
/// condition 1). The crash test kills an FS server mid-transaction and leaves the filesystem
/// half-written on purpose. Pointing it at the shared fixture would make every other FS test's
/// result depend on whether this one had run first, and keeping the image across runs would make
/// each run's starting state a function of the last one's damage. Both are the order-coupled fixture
/// DECISIONS §27 (the filesystem service contract) spent a day on, so `NIFE_KEEP_FILE_DISK`
/// deliberately does **not** apply here: the cross-boot case is interesting for the shared disk
/// and is nothing but noise for this one.
pub(crate) fn mkredoxfs_crash() -> bool {
    let img = crash_disk_path();
    let initial = workspace_root().join("target/redoxfs-crash-initial.tmp");
    if std::fs::write(&initial, file_system_fixture::crash::INITIAL).is_err() {
        eprintln!("mkredoxfs_crash: cannot stage the fixture file");
        return false;
    }
    let initial = initial.display().to_string();
    redoxfs_host(&["mkfs", &img, "16"])
        && redoxfs_host(&["put", &img, file_system_fixture::crash::NAME, &initial])
}

/// **Where the ext4 crash test's disk is written**: the ext4 twin of [`crash_disk_path`]. `cargo
/// xtask ext4-crash` attaches it as `NIFE_EXT4_DISK`, the ext4 leg's block device 5, in a boot of
/// its own.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/1132-ext4-crash-twins.
pub(crate) fn ext4_crash_disk_path() -> String {
    workspace_root()
        .join("target/nifefs-ext4-crash.img")
        .display()
        .to_string()
}

/// **Build the ext4 crash test's image**, the ext4 twin of [`mkredoxfs_crash`]: an ext4 volume
/// that `rsext4` (the implementation that serves it) formats with its journal, holding one file,
/// `cut`, at its known initial value. Its own disk and rebuilt every run, for the reasons
/// [`mkredoxfs_crash`] gives.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/1132-ext4-crash-twins.
pub(crate) fn ext4_crash_disk_builds() -> bool {
    let tree = workspace_root().join("target/ext4-crash-tree");
    let _ = std::fs::remove_dir_all(&tree);
    let staged = std::fs::create_dir_all(&tree).and_then(|()| {
        std::fs::write(
            tree.join(file_system_fixture::crash::NAME),
            file_system_fixture::crash::INITIAL,
        )
    });
    if let Err(e) = staged {
        eprintln!("ext4_crash_disk_builds: cannot stage the fixture file: {e}");
        return false;
    }
    let image = ext4_crash_disk_path();
    let _ = std::fs::remove_file(&image);
    ext4_from_tree(&image, FILE_DISK_MEBIBYTES, &tree.display().to_string())
}

/// Where the GPT-partitioned test image is written. The runners derive exactly this name from
/// `NIFE_DISK` (`${NIFE_DISK%.img}-gpt.img`), so the two stay in lockstep.
fn gpt_disk_path() -> String {
    workspace_root()
        .join("target/nifefs-gpt.img")
        .display()
        .to_string()
}

/// Build the milestone-57 test disk: a 64 MiB image whose partition table **`sgdisk` wrote**.
///
/// A disk `globally_unique_id_partition_table` laid out would test the reader against its own
/// writer, making every mistake symmetrically. So the bytes come from the committed fixture in that
/// crate repository's `tests/fixtures/`, produced by `sgdisk` 1.0.10 (gptfdisk, C++); its README
/// has the regeneration commands. The fixture is the first 34 and last 33 blocks (the primary and
/// backup tables), so the image is the head, zeros, and the tail. Nothing is put in the partitions:
/// what is under test is finding them.
pub(crate) fn mkgptdisk() -> bool {
    const BLOCK: usize = 512;
    const BLOCKS: usize = 131_072; // 64 MiB
    let dir = match crate::farm::package_directory_and_version("globally_unique_id_partition_table")
    {
        Ok((directory, _)) => directory.join("tests/fixtures"),
        Err(e) => {
            eprintln!("mkgptdisk: {e}");
            return false;
        }
    };
    let (Ok(head), Ok(tail)) = (
        std::fs::read(dir.join("sgdisk-64m.head")),
        std::fs::read(dir.join("sgdisk-64m.tail")),
    ) else {
        eprintln!(
            "mkgptdisk: cannot read the sgdisk fixtures in {}",
            dir.display()
        );
        return false;
    };
    if head.len() != 34 * BLOCK || tail.len() != 33 * BLOCK {
        eprintln!(
            "mkgptdisk: the fixtures are {} and {} bytes; expected {} and {}",
            head.len(),
            tail.len(),
            34 * BLOCK,
            33 * BLOCK,
        );
        return false;
    }
    let mut img = std::vec![0u8; BLOCKS * BLOCK];
    img[..head.len()].copy_from_slice(&head);
    let at = BLOCKS * BLOCK - tail.len();
    img[at..].copy_from_slice(&tail);
    let path = gpt_disk_path();
    if let Err(e) = std::fs::write(&path, &img) {
        eprintln!("mkgptdisk: could not write {path}: {e}");
        return false;
    }
    true
}

/// Where the blank test disk is written. The runners derive exactly this name from `NIFE_DISK`
/// (`${NIFE_DISK%.img}-blank.img`), so the two stay in lockstep.
pub(crate) fn blank_disk_path() -> String {
    workspace_root()
        .join("target/nifefs-blank.img")
        .display()
        .to_string()
}

/// Where the NVMe test image is written; the runners take the full path in `NIFE_NVME` rather
/// than deriving it, because unlike the mmio disks it does not ride beside `NIFE_DISK`.
pub(crate) fn nvme_disk_path() -> String {
    workspace_root()
        .join("target/nife-nvme.img")
        .display()
        .to_string()
}

/// Where swish-check's NVMe disk is written (milestone 834 (ioping on nife and Linux)): its own file rather than
/// [`nvme_disk_path`], so a suite leg and a swish-check leg in one checkout do not share a disk.
pub(crate) fn swish_check_nvme_path() -> String {
    workspace_root()
        .join("target/swish-check-nvme.img")
        .display()
        .to_string()
}

/// How big swish-check's NVMe disk is: 8 MiB, the suite's size, which holds the after-reboot
/// script's `ioping` range (4 MiB from 1 MiB).
pub(crate) const SWISH_CHECK_NVME_BYTES: usize = 8 * 1024 * 1024;

/// The NVMe test image (milestone 53's storage half): 8 MiB of zeros behind QEMU's `-device nvme`.
/// **Neither number is load-bearing any more** (milestone 318): the boot test compares the
/// server's size answer against the geometry the kernel read from IDENTIFY rather than against a
/// constant, and proves a write landed where it said by writing a second block rather than by
/// expecting an untouched one to read as zeros. So this file may be any size a controller will
/// take, which is what lets the same test run against xenon's 256 GB Micron. Zeros and 8 MiB
/// because a zero file is cheap to make and small is fast to attach. Regenerated per leg like the blank disk, and for the same reason: the
/// test writes it, and a leg starting from the previous leg's damage is not reproducible alone.
pub(crate) fn mknvmedisk() -> bool {
    let path = nvme_disk_path();
    if let Err(e) = std::fs::write(&path, std::vec![0u8; 8 * 1024 * 1024]) {
        eprintln!("mknvmedisk: could not write {path}: {e}");
        return false;
    }
    true
}

/// Build milestone 57's write-half disk: 64 MiB of **zeros**, and that is the whole point.
///
/// It carries no table, no filesystem and no fixture, because what the guest is going to do to it is
/// write both. Regenerated every run and never shared, for milestone 37's reason (DECISIONS §27): a
/// test that partitions a disk cannot be pointed at an image another test reads, and a test whose
/// starting state is last run's damage is not reproducible on its own. `NIFE_KEEP_FILE_DISK` does
/// not apply here for the same reason it does not apply to the crash image.
pub(crate) fn mkblankdisk() -> bool {
    let path = blank_disk_path();
    let bytes = std::vec![0u8; (moho_abi::blank_disk::DISK_BLOCKS * moho_abi::blank_disk::LOGICAL_BLOCK_BYTES) as usize];
    if let Err(e) = std::fs::write(&path, &bytes) {
        eprintln!("mkblankdisk: could not write {path}: {e}");
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD_REVISION: &str = "f03d95da695d4975b698ace8ad7211b576d5815f";
    const NEW_REVISION: &str = "40046f131205f75c9f9e6609f70e437bb352cbc7";

    /// A lock with one `ext4_server` package, carrying `source` when given.
    ///
    /// Name: provisional.
    fn ext4_lock(source: Option<&str>) -> String {
        let mut lock = "[[package]]\nname = \"ext4_server\"\nversion = \"0.0.0\"\n".to_string();
        if let Some(source) = source {
            lock.push_str(&format!("source = \"{source}\"\n"));
        }
        lock
    }

    /// Two pins extract their revisions and name different target folders.
    ///
    /// Name: provisional.
    #[test]
    fn the_pin_revision_names_the_target_folder() {
        let old = ext4_pin_revision_from_lock(&ext4_lock(Some(&format!(
            "git+https://github.com/nifeos/ext4?rev={OLD_REVISION}#{OLD_REVISION}"
        ))))
        .unwrap()
        .unwrap();
        let new = ext4_pin_revision_from_lock(&ext4_lock(Some(&format!(
            "git+https://github.com/nifeos/ext4?rev={NEW_REVISION}#{NEW_REVISION}"
        ))))
        .unwrap()
        .unwrap();
        assert_eq!(old, OLD_REVISION);
        assert_eq!(new, NEW_REVISION);
        let old_target = ext4_target_relative(&old);
        let new_target = ext4_target_relative(&new);
        assert_ne!(old_target, new_target);
        assert!(old_target.contains(old.as_str()));
        assert!(new_target.contains(new.as_str()));
    }

    /// The workspace lock's pinned revision and the paths derived from it agree.
    ///
    /// Name: provisional.
    #[test]
    fn the_workspace_lock_names_the_ext4_paths() {
        let lock = std::fs::read_to_string(workspace_root().join("Cargo.lock")).unwrap();
        let revision = ext4_pin_revision_from_lock(&lock).unwrap().unwrap();
        assert_eq!(revision.len(), 40);
        assert!(
            revision.bytes().all(|b| b.is_ascii_hexdigit()),
            "{revision}"
        );
        assert_eq!(ext4_pin_revision().unwrap(), revision);
        assert_eq!(
            ext4_target_dir().unwrap(),
            workspace_root()
                .join(ext4_target_relative(&revision))
                .display()
                .to_string()
        );
        assert_eq!(
            ext4_program_relative_elf("x86_64-unknown-none", "ext4_server_program").unwrap(),
            format!(
                "{}/x86_64-unknown-none/release/ext4_server_program",
                ext4_target_relative(&revision)
            )
        );
    }

    /// A lock without a single readable revision is refused.
    ///
    /// Name: provisional.
    #[test]
    fn a_lock_without_one_revision_is_refused() {
        let no_package = "[[package]]\nname = \"other\"\nversion = \"0.0.0\"\n";
        let twice = format!("{}{}", ext4_lock(None), ext4_lock(None));
        let no_hash = ext4_lock(Some("git+https://github.com/nifeos/ext4"));
        let short = ext4_lock(Some("git+https://github.com/nifeos/ext4#abc"));
        let not_hex = ext4_lock(Some(&format!(
            "git+https://github.com/nifeos/ext4#{}",
            "g".repeat(40)
        )));
        for (name, lock) in [
            ("no ext4_server", no_package.to_string()),
            ("two ext4_server", twice),
            ("source without #", no_hash),
            ("short revision", short),
            ("non-hex revision", not_hex),
        ] {
            let error = ext4_pin_revision_from_lock(&lock).unwrap_err();
            assert!(!error.is_empty(), "{name}: empty error");
        }
    }

    /// A patched ext4 checkout has no source, so no revision is pinned.
    ///
    /// Name: provisional.
    #[test]
    fn a_patched_ext4_checkout_has_no_revision() {
        assert_eq!(ext4_pin_revision_from_lock(&ext4_lock(None)).unwrap(), None);
    }

    /// A lock with `moho_abi` and `user_mode_runtime` at the given revisions.
    ///
    /// Name: provisional.
    fn contract_lock(moho_abi: &str, user_mode_runtime: &str) -> String {
        format!(
            "[[package]]\nname = \"moho_abi\"\nversion = \"0.1.0-pre.2\"\n\
             source = \"git+https://github.com/nifeos/moho_abi?rev={moho_abi}#{moho_abi}\"\n\
             [[package]]\nname = \"user_mode_runtime\"\nversion = \"0.1.0\"\n\
             source = \"git+https://github.com/nifeos/user_mode_runtime?rev={user_mode_runtime}#{user_mode_runtime}\"\n"
        )
    }

    /// The contract-pin check accepts matching lock texts and names both revisions when they
    /// differ.
    ///
    /// Name: provisional.
    #[test]
    fn contract_pins_agree_names_both_revisions_when_they_differ() {
        let display_moho = "1".repeat(40);
        let nife_moho = "2".repeat(40);
        let runtime = "3".repeat(40);
        let display = contract_lock(&display_moho, &runtime);
        let nife = contract_lock(&nife_moho, &runtime);
        assert!(contract_pins_agree(&display, &display).is_ok());
        let error = contract_pins_agree(&display, &nife).unwrap_err();
        assert!(
            error.contains(&display_moho) && error.contains(&nife_moho),
            "{error}"
        );
    }

    /// A lock with one `compositor` package, carrying `source` when given.
    ///
    /// Name: provisional.
    fn compositor_lock(source: Option<&str>) -> String {
        let mut lock = "[[package]]\nname = \"compositor\"\nversion = \"0.1.0\"\n".to_string();
        if let Some(source) = source {
            lock.push_str(&format!("source = \"{source}\"\n"));
        }
        lock
    }

    /// A patched display checkout has no source, so no revision is pinned.
    ///
    /// Name: provisional.
    #[test]
    fn a_patched_display_checkout_has_no_revision() {
        assert_eq!(
            pin_revision_from_lock(&compositor_lock(None), "compositor").unwrap(),
            None
        );
        let revision = pin_revision_from_lock(
            &compositor_lock(Some(&format!(
                "git+https://github.com/nifeos/display?rev={NEW_REVISION}#{NEW_REVISION}"
            ))),
            "compositor",
        )
        .unwrap()
        .unwrap();
        assert_eq!(revision, NEW_REVISION);
    }

    /// A patched contract crate is refused as patched, not compared.
    ///
    /// Name: provisional.
    #[test]
    fn a_patched_contract_crate_is_refused_as_patched() {
        let runtime = "3".repeat(40);
        let patched = format!(
            "[[package]]\nname = \"moho_abi\"\nversion = \"0.1.0-pre.2\"\n\
             [[package]]\nname = \"user_mode_runtime\"\nversion = \"0.1.0\"\n\
             source = \"git+https://github.com/nifeos/user_mode_runtime?rev={runtime}#{runtime}\"\n"
        );
        let regular = contract_lock(&"1".repeat(40), &runtime);
        let error = contract_pins_agree(&patched, &regular).unwrap_err();
        assert!(
            error.contains("moho_abi") && error.contains("patched"),
            "{error}"
        );
    }
}
