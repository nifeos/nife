//! The host-side checks that run after a boot, against the images the guest wrote.
//!
//! A guest can only report what it believes it did. These open the same disks from outside,
//! with the same parsers, and say what is actually on them.

use std::path::PathBuf;

use crate::disk::{blank_disk_path, crash_disk_path, ext4_crash_disk_path, file_disk_path};
use crate::host::capture;
use crate::installed_files::{installed_files, one_install_added};

/// After a test run, read the blank disk back **from the host** and check what the guest put on it:
/// the partition table with `globally_unique_id_partition_table`, and the filesystem
/// inside the data partition, read in place by the pinned engine through `tools/redoxfs_host`.
/// Returns whether both hold.
///
/// This is a different program, on a different operating system, with a different engine build,
/// opening the file the run left behind; if it and the in-guest check ever disagreed, the guest
/// would be the one to doubt. The partition is named by type GUID, not slot number, as the guest's
/// `mkfs` finds it: the type is what the partition is, and the slot is this table's current order.
/// See nifeos/record:notes/host-recovery/devices-and-partitions.md.
///
/// # BUGS
/// - The table is not checked against the image's size (`check_disk_size`); the protective MBR's
///   size field is the only check of the disk's size here.
pub(crate) fn blank_check_after_run() -> bool {
    use globally_unique_id_partition_table::PartitionTable;
    use moho_abi::blank_disk as blank;
    let moho_data = uuid::Uuid::from_u128(moho_abi::partition_type::MOHO_DATA);

    let path = blank_disk_path();
    let Ok(img) = std::fs::read(&path) else {
        eprintln!("BLANK IMAGE CHECK FAILED: cannot read {path}");
        return false;
    };
    let lba = blank::LOGICAL_BLOCK_BYTES as usize;
    if img.len() < 34 * lba {
        eprintln!("BLANK IMAGE CHECK FAILED: {path} is {} bytes", img.len());
        return false;
    }

    // The table the guest wrote, judged by the parser the guest did not run: this process's own
    // copy, on the host, against the bytes on disk.
    if let Err(e) = globally_unique_id_partition_table::master_boot_record::validate(
        &img[..lba],
        blank::DISK_BLOCKS,
    ) {
        eprintln!("BLANK IMAGE CHECK FAILED: the protective MBR the guest wrote is bad: {e:?}");
        return false;
    }
    let table = match PartitionTable::parse(&img[lba..2 * lba], &img[2 * lba..34 * lba]) {
        Ok(t) => t,
        Err(e) => {
            eprintln!(
                "BLANK IMAGE CHECK FAILED: the guest's partition table does not parse: {e:?}"
            );
            return false;
        }
    };
    let parts: Vec<_> = table.partitions().collect();
    if parts.len() != blank::PARTITIONS {
        eprintln!(
            "BLANK IMAGE CHECK FAILED: the guest wrote {} partitions, expected {}",
            parts.len(),
            blank::PARTITIONS,
        );
        return false;
    }
    // Every unique GUID distinct and version 4. Two partitions with one id is the failure the
    // entropy capability exists to prevent, and it is invisible to everything else here.
    for (i, (_, part)) in parts.iter().enumerate() {
        let text = format!("{:X}", part.unique_guid);
        if text.as_bytes()[14] != b'4' {
            eprintln!(
                "BLANK IMAGE CHECK FAILED: partition {i}'s unique GUID is not version 4: {text}",
            );
            return false;
        }
        for (j, (_, other)) in parts.iter().enumerate() {
            if i != j && part.unique_guid == other.unique_guid {
                eprintln!("BLANK IMAGE CHECK FAILED: partitions {i} and {j} share a unique GUID");
                return false;
            }
        }
    }
    if !parts.iter().any(|(_, p)| p.type_guid == moho_data) {
        eprintln!("BLANK IMAGE CHECK FAILED: no Moho data partition on the guest's disk");
        return false;
    }

    // The filesystem inside it, opened by the pinned engine on the host, at the offset the tool
    // works out from the same table this function just checked.
    let data_type = format!("{moho_data:X}");
    let out = capture(
        "cargo",
        &[
            "run",
            "--quiet",
            "--manifest-path",
            "tools/redoxfs_host/Cargo.toml",
            "--",
            "cat",
            &path,
            blank::MADE_NAME,
            "--partition-type",
            &data_type,
        ],
    );
    match out.as_deref() {
        Some(s) if s.as_bytes() == blank::MADE_BODY => {
            eprintln!(
                "blank image: the guest partitioned it ({} partitions, distinct v4 GUIDs) and the \
                 host engine reads `{}` out of the filesystem the guest created",
                parts.len(),
                blank::MADE_NAME,
            );
            true
        }
        other => {
            eprintln!(
                "BLANK IMAGE CHECK FAILED: the host tool did not read the guest's file back (got \
                 {:?}). The table is fine, so this is the filesystem `mkfs` made.",
                other.unwrap_or("<host tool error: the partition did not even open>"),
            );
            false
        }
    }
}

/// After a test run, reopen the **crash** image with the host tool and confirm the property holds
/// from outside the guest: `cut` reads back as exactly one of the two payloads, whole.
///
/// This is the half a cache cannot fake. The guest's verifier read the file back through an FS
/// server that had just mounted the damaged disk; this is a different process, on the host, with the
/// pinned engine, opening the image the run left behind. It also proves the image is still a
/// consistent RedoxFS at all, because `cat` cannot succeed on one that is not.
pub(crate) fn redoxfs_crash_check_after_run() -> bool {
    let out = capture(
        "cargo",
        &[
            "run",
            "--quiet",
            "--manifest-path",
            "tools/redoxfs_host/Cargo.toml",
            "--",
            "cat",
            &crash_disk_path(),
            file_system_fixture::crash::NAME,
        ],
    );
    let want_a = file_system_fixture::crash::A;
    let want_b = file_system_fixture::crash::B;
    match out.as_deref() {
        Some(s) if s.as_bytes() == want_a => {
            eprintln!(
                "crash image: `cut` holds payload A, whole (the interrupted write is absent)"
            );
            true
        }
        Some(s) if s.as_bytes() == want_b => {
            eprintln!(
                "crash image: `cut` holds payload B, whole (the interrupted write completed)"
            );
            true
        }
        other => {
            eprintln!(
                "CRASH CONSISTENCY FAILED: after a kill mid-transaction the image's `cut` is \
                 neither payload whole (got {:?}). A write must be wholly present or wholly absent.",
                other.unwrap_or("<host tool error: the image did not even open>"),
            );
            false
        }
    }
}

/// After a test run, read the file disk back **with Linux's own tools** and confirm it is a clean
/// ext4 volume, that the file the file server served reads back byte for byte, and that the write
/// the `std::fs` test performed **reached the disk**.
///
/// The image is checked on a copy ([`file_disk_check_copy`]): the journal is replayed, then
/// `e2fsck -fn` must find nothing to fix, and `debugfs` reads the names and bytes the checks below
/// compare. The `scratch` half is the on-disk half of the write proof, and it is the part a cache
/// cannot fake: the guest read its own write back through the same server, but this reads the
/// image with a different implementation on a different operating system.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-cut-over.
pub(crate) fn file_disk_check_after_run() -> bool {
    let Some(img) = file_disk_check_copy() else {
        return false;
    };
    reads_back(
        &img,
        file_system_fixture::MOTD_NAME,
        file_system_fixture::MOTD,
    ) && reads_back(
        &img,
        file_system_fixture::SCRATCH_NAME,
        file_system_fixture::WRITE_PATTERN,
    ) && subtree_was_confined(&img)
        && glob_grant_took_exactly_the_match(&img)
}

/// **Copy the file disk aside and check it as e2fsprogs would**, returning the copy's path.
///
/// The journal is replayed first, on the copy (`e2fsck -E journal_only -y`), because the server
/// commits each change to the journal before it replies and a volume can be left with committed
/// transactions not yet written home. Then `e2fsck -fn` must exit 0: a forced, read-only check of
/// the whole volume that finds nothing. The original image is never written, so a failure here can
/// be reproduced from the file the run left.
///
/// # BUGS
///
/// - **`e2fsck` and `debugfs` must be on `PATH`.** On macOS, Homebrew's `e2fsprogs` is keg-only,
///   so its `sbin` directory has to be added by hand; without it every check here fails.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-cut-over.
pub(crate) fn file_disk_check_copy() -> Option<String> {
    ext4_check_copy(&file_disk_path(), "FILE DISK CHECK", "file disk check")
}

/// [`file_disk_check_copy`] for any ext4 image: copy `original` aside, replay its journal on the
/// copy, and require `e2fsck -fn` clean. `failed` and `passed` begin the lines it prints either
/// way, so each disk's verdict names that disk.
fn ext4_check_copy(original: &str, failed: &str, passed: &str) -> Option<String> {
    let copy = original.replace(".img", "-check.img");
    if let Err(e) = std::fs::copy(original, &copy) {
        eprintln!("{failed} FAILED: cannot copy {original}: {e}");
        return None;
    }
    // `e2fsck` exits 1 when it changed the volume (the replay), and 0 when there was nothing to
    // replay; either leaves a volume whose journal is empty.
    let replayed = std::process::Command::new("e2fsck")
        .args(["-E", "journal_only", "-y", &copy])
        .status()
        .map(|status| matches!(status.code(), Some(0 | 1)));
    if !matches!(replayed, Ok(true)) {
        eprintln!(
            "{failed} FAILED: `e2fsck -E journal_only -y` could not replay the journal ({replayed:?})"
        );
        return None;
    }
    let checked = std::process::Command::new("e2fsck")
        .args(["-f", "-n", &copy])
        .status();
    match checked {
        Ok(status) if status.success() => {
            eprintln!("{passed}: `e2fsck -fn` finds the volume clean");
            Some(copy)
        }
        other => {
            eprintln!("{failed} FAILED: `e2fsck -fn` on the replayed copy: {other:?}");
            None
        }
    }
}

/// **After the ext4 crash boot, judge its disk with Linux's tools**: the ext4 twin of
/// [`redoxfs_crash_check_after_run`], and the same property, held by a second implementation. The
/// journal the killed server left is replayed by `e2fsck` (on a copy), the volume must then be
/// clean under `e2fsck -fn`, and `debugfs` must read `cut` as payload A or payload B whole: never
/// the initial value, a mixture or a length nobody wrote.
///
/// The guest's verifier already read `cut` through a recovering `ext4_server`; this is the same
/// question asked of e2fsprogs, so a recovery that only `rsext4` understands does not pass.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/1132-ext4-crash-twins.
pub(crate) fn ext4_crash_disk_is_whole_after_run() -> bool {
    use file_system_fixture::crash;
    let Some(copy) = ext4_check_copy(
        &ext4_crash_disk_path(),
        "EXT4 CRASH CHECK",
        "ext4 crash image",
    ) else {
        return false;
    };
    let request = format!("cat /{}", crash::NAME);
    let out = capture("debugfs", &["-R", &request, &copy]);
    match out.as_deref() {
        Some(s) if s.as_bytes() == crash::A => {
            eprintln!(
                "ext4 crash image: `cut` holds payload A, whole (the interrupted write is absent)"
            );
            true
        }
        Some(s) if s.as_bytes() == crash::B => {
            eprintln!(
                "ext4 crash image: `cut` holds payload B, whole (the interrupted write completed)"
            );
            true
        }
        other => {
            eprintln!(
                "EXT4 CRASH CHECK FAILED: after a kill mid-transaction the volume's `cut` is \
                 neither payload whole (got {:?}). A write must be wholly present or wholly absent.",
                other.unwrap_or("<debugfs error: the volume did not even open>"),
            );
            false
        }
    }
}

/// **The installed-programs table and the files it names, read back by Linux's tools after
/// `script/swish-check`'s boots** (milestone 1131 (ext4 becomes the launch store, and Linux reads
/// the image)): the file disk passes [`file_disk_check_copy`], the live generation has lines
/// ([`live_generation`]), and every program an install placed, in any generation, holds the bytes
/// its package holds ([`installed_files`]). Returns whether all hold, after printing the
/// generation and the programs compared.
///
/// What `jig` installed is the guest's claim; this is the volume's, read by another
/// implementation from the image the boots left.
///
/// `packages` is where the boots' package files are, or `None` when they typed none of the
/// script's installs. A fresh file disk has no installed-programs table
/// ([`crate::disk::seed_installed`] installs nothing), so a run that typed none, such as a
/// one-boot probe, has no table to read: it still requires the volume clean, and reads nothing
/// back.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-cut-over.
pub(crate) fn installed_table_after_run(arch: &str, packages: Option<&[PathBuf]>) -> bool {
    let Some(img) = file_disk_check_copy() else {
        return false;
    };
    let Some(packages) = packages else {
        eprintln!(
            "file disk check ({arch}): the boots typed no install, so the volume holds no \
             installed-programs table to read back"
        );
        return true;
    };
    if live_generation(arch, &img).is_none() {
        return false;
    }
    let compared = volume_generations(&img)
        .ok_or_else(|| format!("`{}` did not list", installed_programs::DIRECTORY))
        .and_then(|generations| {
            let read = |path: &str| volume_file(&img, path);
            installed_files(&generations, &read, arch, packages)
        });
    match compared {
        Ok(paths) => {
            eprintln!(
                "file disk check ({arch}): debugfs reads {} installed programs, each the bytes its \
                 package holds: {}",
                paths.len(),
                paths.join(", "),
            );
            true
        }
        Err(why) => {
            eprintln!("FILE DISK CHECK FAILED ({arch}): {why}");
            false
        }
    }
}

/// **A composed image's launch volume after a boot that installed `package` at `version` on it**,
/// read back by Linux's tools: the volume passes [`file_disk_check_copy`], generation 2 is live,
/// it is generation 1 with that install added ([`one_install_added`]), and every program an install
/// placed holds the bytes its package holds ([`installed_files`]). Returns whether all hold, after
/// printing the rows kept and the programs compared.
///
/// Generation 1 is the one `base-image` wrote on the host, so this is the one check that `jig` can
/// read it and make the next from it.
///
/// Name: provisional, minted 2026-12-25 (UTC) by lane/5313-launch-volume-install.
pub(crate) fn launch_volume_after_run(
    arch: &str,
    packages: &[PathBuf],
    (package, version): (&str, &str),
) -> bool {
    let checked = || {
        let img = file_disk_check_copy().ok_or("the volume did not pass the file disk check")?;
        let live = live_generation(arch, &img).ok_or("there is no live generation")?;
        if live != 2 {
            return Err(format!("generation {live} is live, not 2"));
        }
        let generations = volume_generations(&img)
            .ok_or_else(|| format!("`{}` did not list", installed_programs::DIRECTORY))?;
        let text = |number: &str| {
            generations
                .iter()
                .find(|(name, _)| name == number)
                .map(|(_, text)| text.as_str())
                .ok_or_else(|| format!("generation {number} is missing"))
        };
        let kept = one_install_added(text("1")?, text("2")?, package, version)?;
        let read = |path: &str| volume_file(&img, path);
        installed_files(&generations, &read, arch, packages).map(|paths| (kept, paths))
    };
    match checked() {
        Ok((kept, paths)) => {
            eprintln!(
                "launch volume check ({arch}): generation 2 keeps {kept} rows of generation 1, and \
                 debugfs reads {} installed programs, each the bytes its package holds: {}",
                paths.len(),
                paths.join(", "),
            );
            true
        }
        Err(why) => {
            eprintln!("LAUNCH VOLUME CHECK FAILED ({arch}): {why}");
            false
        }
    }
}

/// The number of the live generation on the checked copy `image`: `activation/current` names it,
/// and it is a file with lines in it. `None` after saying which does not hold.
///
/// Name: provisional, minted 2026-12-25 (UTC) by lane/5313-installed-files.
fn live_generation(arch: &str, image: &str) -> Option<u32> {
    let read = |name: &str| {
        let request = format!("cat /{}/{name}", installed_programs::DIRECTORY);
        capture("debugfs", &["-R", &request, image]).unwrap_or_default()
    };
    let current = read(installed_programs::CURRENT);
    let Some(number) = installed_programs::parse_current(&current) else {
        eprintln!(
            "FILE DISK CHECK FAILED ({arch}): `{}/{}` reads {current:?}, not a generation number",
            installed_programs::DIRECTORY,
            installed_programs::CURRENT,
        );
        return None;
    };
    let mut name = [0u8; 10];
    let generation = installed_programs::generation_name(number, &mut name).to_string();
    let rows = read(&generation).lines().count();
    if rows == 0 {
        eprintln!(
            "FILE DISK CHECK FAILED ({arch}): `{}/{generation}`, the live generation, is empty or \
             missing",
            installed_programs::DIRECTORY,
        );
        return None;
    }
    eprintln!(
        "file disk check ({arch}): debugfs reads generation {number}, {rows} lines, as the live \
         installed-programs table"
    );
    Some(number)
}

/// The bytes of the file at `path` on the checked copy `image`, as `debugfs`'s `cat` writes them,
/// empty on failure. Not [`capture`], which returns text, and a program is not text.
///
/// Name: provisional, minted 2026-12-25 (UTC) by lane/5313-installed-files.
fn volume_file(image: &str, path: &str) -> Vec<u8> {
    let request = format!("cat /{path}");
    match std::process::Command::new("debugfs")
        .args(["-R", &request, image])
        .output()
    {
        Ok(out) if out.status.success() => out.stdout,
        _ => Vec::new(),
    }
}

/// Every generation of the installed-programs table on the checked copy `image`, as (name, text):
/// the files of the table's directory whose names are all digits. `None` when the directory does
/// not list.
///
/// Name: provisional, minted 2026-12-25 (UTC) by lane/5313-installed-files.
fn volume_generations(image: &str) -> Option<Vec<(String, String)>> {
    let names = debugfs_ls(image, installed_programs::DIRECTORY)?;
    let generations = names
        .into_iter()
        .filter(|name| name.bytes().all(|b| b.is_ascii_digit()))
        .map(|name| {
            let path = format!("{}/{name}", installed_programs::DIRECTORY);
            let text = String::from_utf8_lossy(&volume_file(image, &path)).into_owned();
            (name, text)
        })
        .collect();
    Some(generations)
}

/// **The set grant, witnessed from outside the guest** (milestone 47 (navigation and naming)'s
/// globbing lane): the host, with `debugfs`, reading the image the run left behind. Returns
/// whether it holds; an untouched fixture (the guest never ran the set grant) passes.
///
/// Three claims, which only mean anything together. The two matched names are gone, so "the
/// expansion is the grant" is a fact about the disk. The two unmatched names, one entry away and
/// removable by the caretaker a hop up, are still there, so their survival is a fact about the
/// *set*. The unmatched directory still holds its file, since a set capability with no `-r` cannot
/// look inside even one it matched. See nifeos/record:notes/glob-grant/tests.md.
fn glob_grant_took_exactly_the_match(img: &str) -> bool {
    use file_system_fixture::tree;
    let Some(globset) = debugfs_ls(img, tree::GLOBSET) else {
        eprintln!("milestone-47 glob check: `{}` did not list", tree::GLOBSET);
        return false;
    };
    // A boot that never ran the test: the fixture is untouched, and this check has nothing to say.
    // `subtree_was_confined` makes the same allowance for the same
    // reason (a `run` that skipped the FS tests must not fail the gate).
    let matched_gone = ![tree::GLOB_ONE, tree::GLOB_TWO]
        .iter()
        .any(|n| globset.iter().any(|got| got == n));
    if !matched_gone && globset.len() == 4 {
        eprintln!(
            "milestone-47 glob check: `{}` is untouched; the guest never ran the set grant (skipping)",
            tree::GLOBSET
        );
        return true;
    }
    for name in [tree::GLOB_ONE, tree::GLOB_TWO] {
        if globset.iter().any(|got| got == name) {
            eprintln!(
                "MILESTONE-47 GLOB FAILED: `{name}` matched the pattern and is still in `{}` \
                 ({globset:?}). What the expansion showed is not what the grant took away.",
                tree::GLOBSET,
            );
            return false;
        }
    }
    for name in [tree::GLOB_MISS, tree::GLOB_DIRECTORY] {
        if !globset.iter().any(|got| got == name) {
            eprintln!(
                "MILESTONE-47 GLOB FAILED: `{name}` did NOT match the pattern and is gone from \
                 `{}` ({globset:?}). A set capability reached a name one directory entry away that \
                 the command line never designated.",
                tree::GLOBSET,
            );
            return false;
        }
    }
    let inner = format!("{}/{}", tree::GLOBSET, tree::GLOB_DIRECTORY);
    match debugfs_ls(img, &inner) {
        Some(names) if names.iter().any(|n| n == tree::GLOB_INNER) => {
            eprintln!(
                "glob grant: `{}` matched two names in `{}` and exactly those two are gone; \
                 {globset:?} is what the pattern did not designate",
                core::str::from_utf8(tree::GLOB_PATTERN).unwrap_or("?"),
                tree::GLOBSET,
            );
            true
        }
        other => {
            eprintln!(
                "MILESTONE-47 GLOB FAILED: `{inner}` holds {other:?} and should still hold `{}`. \
                 An unmatched directory was walked into.",
                tree::GLOB_INNER,
            );
            false
        }
    }
}

/// **The directory capability's confinement, asserted from outside the confined program**
/// (milestone 47), on the image the run left behind. Returns whether every fixture name is still in
/// the root, none of the attacker's names is, its creations (one renamed, one not) are in `sub`,
/// `other/secret` and `sub/inner` read back unchanged, and both shells pass
/// [`shell_navigation_landed`]. See nifeos/record:notes/dir-capability/tests-and-stack-usage.md.
///
/// # BUGS
/// - The root check is containment, not equality, because other tests write the root too
///   (`made-by-std`), and an exact match would manufacture failures (§27 (the filesystem service)).
///   A leaked name matching neither fixture prefix slips past.
fn subtree_was_confined(img: &str) -> bool {
    use file_system_fixture::tree;

    let (Some(root), Some(sub)) = (debugfs_ls(img, "/"), debugfs_ls(img, tree::SUB)) else {
        eprintln!("milestone-47 confinement check: the image did not list after the run");
        return false;
    };
    for want in tree::ROOT_ENTRIES {
        if !root.iter().any(|n| n == want) {
            eprintln!(
                "MILESTONE-47 CONFINEMENT FAILED: `{want}` is gone from the image root (it holds \
                 {root:?}). Nothing in this run held a capability that could remove it.",
            );
            return false;
        }
    }
    // A run index is appended to each name so three attacker runs sharing one image do not collide,
    // so the prefix is what identifies a creation rather than the whole name.
    let attackers_own = |n: &String| {
        n.starts_with(tree::MADE)
            || n.starts_with(tree::MADE_DIRECTORY)
            || n.starts_with(tree::MOVED)
    };
    if let Some(leaked) = root.iter().find(|n| attackers_own(n)) {
        eprintln!(
            "MILESTONE-47 CONFINEMENT FAILED: `{leaked}` is in the image ROOT. A program granted a \
             capability to `{}` created a name in its parent.",
            tree::SUB,
        );
        return false;
    }
    let count = |prefix: &str| sub.iter().filter(|n| n.starts_with(prefix)).count();
    let (made_files, made_dirs, moved) = (
        count(tree::MADE),
        count(tree::MADE_DIRECTORY),
        count(tree::MOVED),
    );
    if made_files == 0 || made_dirs == 0 {
        eprintln!(
            "milestone-47 confinement check: `{}` holds {sub:?}, with {made_files} created files \
             and {made_dirs} created directories. The attacker created nothing, so \"nothing it \
             made escaped to the root\" is true of a capability that reaches nothing at all.",
            tree::SUB,
        );
        return false;
    }
    // `made_files` counts the names that were created and NOT renamed, so requiring both counts to
    // be non-zero is the `REMOVE` rung asserted from out here: a capability carrying it moved a
    // name, and one without it left its own name exactly where it made it.
    if moved == 0 {
        eprintln!(
            "MILESTONE-47 CONFINEMENT FAILED: `{}` holds {sub:?} and nothing was renamed. A \
             capability carrying REMOVE and CREATE must be able to move a name it made, or the \
             refusals the other runs report are refusals of a verb that never works.",
            tree::SUB,
        );
        return false;
    }
    let sibling = format!("{}/{}", tree::OTHER, tree::SECRET);
    let granted = format!("{}/{}", tree::SUB, tree::INNER);
    reads_back(img, &sibling, tree::SECRET_BODY)
        && reads_back(img, &granted, tree::INNER_BODY)
        && shell_navigation_landed(&root, &sub)
        && match debugfs_ls(img, tree::OTHER) {
            // The **second** shell's leavings, in the sibling it was rooted at. Checking only `sub`
            // would leave the headline property half-witnessed from out here: two shells with two
            // roots each wrote into their own and neither into the other's.
            Some(other) => shell_navigation_landed(&root, &other),
            None => false,
        }
}

/// **`rm` witnessed from outside the guest** (milestone 47's commands). `root` is the image root's
/// listing and `home` the listing of the directory a shell was rooted at, both read on the host by
/// `debugfs` after the run. Returns whether the name the shell removed is absent from
/// `home`, the names it kept, made and touched are present, and none is in `root`.
///
/// The kept name is what makes "the removed name is absent" non-vacuous. `touch`'s content claim (a
/// second `touch` does not truncate) is checked in-guest, since this file has no run index to
/// rebuild the exact name `reads_back` would need. See nifeos/record:notes/shell-navigation.md.
fn shell_navigation_landed(root: &[String], home: &[String]) -> bool {
    use file_system_fixture::tree;
    let count = |dir: &[String], prefix: &str| dir.iter().filter(|n| n.starts_with(prefix)).count();

    if count(home, tree::NAVIGATION_KEPT) == 0 || count(home, tree::NAVIGATION_DIRECTORY) == 0 {
        eprintln!(
            "milestone-47 navigation check: a shell's root holds {home:?}, with nothing a \
             navigating shell made in it. \"what it removed is gone\" is true of a shell that \
             created nothing, so this proves nothing without it.",
        );
        return false;
    }
    if count(home, tree::NAVIGATION_TOUCH) == 0 {
        eprintln!(
            "MILESTONE-47 NAVIGATION FAILED: a shell's root holds no `{}` name, so its `touch` \
             never reached the platter: {home:?}",
            tree::NAVIGATION_TOUCH,
        );
        return false;
    }
    if count(home, tree::NAVIGATION_GONE) != 0 {
        eprintln!(
            "MILESTONE-47 NAVIGATION FAILED: a shell's root still holds a `{}` name, so its `rm` \
             reported success and never reached the platter: {home:?}",
            tree::NAVIGATION_GONE,
        );
        return false;
    }
    let leaked = |n: &&String| {
        n.starts_with(tree::NAVIGATION_KEPT)
            || n.starts_with(tree::NAVIGATION_GONE)
            || n.starts_with(tree::NAVIGATION_DIRECTORY)
            || n.starts_with(tree::NAVIGATION_TOUCH)
    };
    if let Some(name) = root.iter().find(leaked) {
        eprintln!(
            "MILESTONE-47 NAVIGATION FAILED: `{name}` is in the image ROOT. A shell rooted at a \
             subtree made a name in its parent.",
        );
        return false;
    }
    true
}

/// The names in one directory of the checked copy `image`, sorted, without `.` and `..`, read
/// with `debugfs`'s `ls -p`, whose lines are `/inode/mode/uid/gid/name/size/`. `None` when the
/// directory does not list: every directory holds `.`, so a listing without it is a refusal
/// (`debugfs` reports a missing name on its error stream and still exits 0).
fn debugfs_ls(image: &str, path: &str) -> Option<Vec<String>> {
    let request = format!("ls -p /{}", path.trim_start_matches('/'));
    let out = capture("debugfs", &["-R", &request, image])?;
    let entries: Vec<String> = out
        .lines()
        .filter_map(|line| line.split('/').nth(5).map(str::to_string))
        .collect();
    if !entries.iter().any(|name| name == ".") {
        eprintln!("file disk check: `{path}` did not list");
        return None;
    }
    let mut names: Vec<String> = entries
        .into_iter()
        .filter(|name| name != "." && name != "..")
        .collect();
    names.sort();
    Some(names)
}

/// `cat` one file out of the checked copy `image` with `debugfs` and compare it byte for byte.
fn reads_back(image: &str, name: &str, want: &[u8]) -> bool {
    let request = format!("cat /{}", name.trim_start_matches('/'));
    let out = capture("debugfs", &["-R", &request, image]);
    match out {
        Some(s) if s.as_bytes() == want => true,
        other => {
            eprintln!(
                "FILE DISK CHECK FAILED: {name} did not read back after the run (got {:?})",
                other.as_deref().unwrap_or("<debugfs error>")
            );
            false
        }
    }
}
