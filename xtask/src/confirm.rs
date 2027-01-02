//! **The gate `rollback` is the mirror of**: an upgrade that comes up is confirmed by the running
//! system, and the machine keeps it. A rollback mechanism alone reverts every good upgrade a few
//! boots later, so one nobody has watched *not* roll back is as unproven as one nobody has watched
//! roll back.

//! # The boots
//!
//! | | |
//! |---|---|
//! | 1 | the stick installs itself, exactly as `cargo xtask install-boot`'s first boot does |
//! | | *the host writes an upgrade into slot 1 and marks it on trial, above slot 0, with one try* |
//! | 2 | the machine picks slot 1, spends its one try, **comes up**, and says so on the disk |
//! | 3 | the machine picks slot 1 again, on a slot with no tries left |
//! | 4 | `update-boot` only: the host stages the upgrade again and flips one byte of its kernel member; the machine refuses the digest, marks slot 1 unreadable, and boots slot 0 |
//! | 5 | `update-boot` only: the host stages the upgrade again, then damages both slot headers; the machine refuses both and boots the image in this file |
//!
//! The upgrade is a version 1 copy of the working image, staged as `rollback` stages it, or a
//! version 2 slot's kernel, archive and system manifest. `cargo xtask update-boot` runs the same
//! boots with the composed kernel, archive and system manifest in slot 1, and adds boots 4 and 5
//! ([`Upgrade`]). It also writes a placeholder over the installed chooser before staging, so
//! staging the version 2 slot must replace the chooser before it writes the slot, and boot 5's
//! `jig list` must show the composed catalog from the new chooser's embedded fallback image.

//! # What it asserts
//!
//! Boot 3 is the whole assertion: `boot_slot::State::is_bootable` refuses `tries = 0` unless the
//! successful bit is set, so choosing slot 1 means reading a bit boot 2 wrote, with only the disk
//! between two QEMU processes. One try, so priority alone cannot pass a machine whose confirmation
//! did nothing. Boot 2 must choose slot 1 and be told so (`boot_slot::cmdline`), reach a shell, read
//! the file `ext4_formatter` wrote (`install_service::confirm`'s criterion) and write `slot 1 confirmed`; boot
//! 3 must choose slot 1 without mentioning slot 0 and, the write being idempotent, write nothing.
//! The disk must then show slot 1 at `tries = 0, successful = 1`, priority untouched, slot 0 as
//! installed.

//! # BUGS
//!
//! - The upgrade is staged by this gate, not by nife; the format goes through the installer's
//!   crates, and the program that will stage upgrades does not exist yet.
//! - No power cut during the confirming write; nothing here can cut QEMU's power mid-write.
//! - The two disk clients cannot collide on the boot path only by ordering
//!   (`install_service::confirm` names it a foot gun); a pass shows it held, not that it is enforced.
//! - OVMF is one, generous firmware. x86_64 only, as the chooser is. Several minutes under TCG,
//!   so it is not in `script/test`'s default legs.
//! - The table it reads is not checked against the image's size (`check_disk_size`).
//! - The old chooser `update-boot` writes is a placeholder, not an old chooser binary; the
//!   replacement is proved by the machine booting after the placeholder is overwritten.

use boot_slot::State;
use globally_unique_id_partition_table::PartitionTable;

use crate::install;
use crate::rollback::{
    LBA, PRIMARY_BYTES, TRIAL_PRIORITY, UpgradeImage, read_table, slot_states, stage_an_upgrade,
};

/// A boot slot's partition type, from the binary interface's value.
const MOHO_BOOT: uuid::Uuid = uuid::Uuid::from_u128(moho_abi::partition_type::MOHO_BOOT);

/// What boot 2's transcript must contain: the chooser's two lines, the confirmation, and a shell
/// that read a file off the installed disk.
fn boot_two_wants() -> [&'static str; 5] {
    [
        "uefi_loader: starting boot slot 1",
        "uefi_loader: started from boot slot 1",
        "slot 1 confirmed",
        install::SHELL_UP.as_str(),
        "1 8 49",
    ]
}

/// And boot 3's: the same slot chosen with no tries left, and no second write to the table.
const BOOT_THREE_WANTS: [&str; 3] = [
    "uefi_loader: starting boot slot 1",
    "already confirmed; nothing written",
    "1 8 49",
];

/// What a shell is asked to do on a boot that is allowed to come all the way up, and the marker
/// each answer is keyed on. `rollback`'s boot 3 does the same thing for the same reason: reaching a
/// prompt is the claim, and reading a file `ext4_formatter` wrote is what makes it one.
fn the_prompt_answers() -> [(&'static str, &'static str); 3] {
    let [banner, ls] = install::ls_at_the_prompt();
    [banner, ls, ("made-on-target", "wc made-on-target\r")]
}

/// [`the_prompt_answers`], with `jig list` typed between the two when there is a catalog to read. The
/// `wc` waits for the catalog's last line, so it is typed after `jig` has finished and not into a
/// program still running.
fn at_the_prompt(catalog_lines: &[String]) -> Vec<(&str, &str)> {
    let Some(last) = catalog_lines.last() else {
        return the_prompt_answers().to_vec();
    };
    vec![
        the_prompt_answers()[0],
        the_prompt_answers()[1],
        ("made-on-target", "jig list\r"),
        (last.as_str(), "wc made-on-target\r"),
    ]
}

/// **What differs between the gates that confirm an upgrade**: the image staged into slot 1, what
/// boot 2 must show about it, and whether the extra update-boot boots run.
pub(crate) struct Upgrade {
    /// The version 1 file or version 2 slot files staged into slot 1. `None` stages the install's
    /// own file, a copy of the working image.
    pub(crate) image: Option<UpgradeImage>,
    /// Run boots 4 and 5: the member digest refusal, then both slot headers damaged, asserting
    /// the fallback and unchanged attribute words.
    pub(crate) both_refused_boot: bool,
    /// `jig list`'s lines that boot 2 must print, in catalog order. Empty asks nothing of the
    /// catalog and types nothing at `jig`.
    pub(crate) catalog_lines: Vec<String>,
    /// Lines that boot 2 must not print: a package the installing image vouches for and this one
    /// does not, which is what tells the two images apart.
    pub(crate) not_in_catalog: Vec<String>,
    /// Bytes the gate writes over the installed disk's ESP chooser after the install and before
    /// the upgrade is staged, standing in for the pre-version-2 chooser that does not read version
    /// 2. `confirm_boot` sets it to `None`.
    pub(crate) old_chooser: Option<Vec<u8>>,
}

/// **The gate.** `true` only if a good upgrade was confirmed and then chosen again with no tries
/// left.
pub(crate) fn confirm_boot() -> bool {
    confirm_an_upgrade("confirm-boot", || {
        Some(Upgrade {
            image: None,
            both_refused_boot: false,
            catalog_lines: Vec::new(),
            not_in_catalog: Vec::new(),
            old_chooser: None,
        })
    })
}

/// **The boots**, for whatever `upgrade` says to stage into slot 1, named `gate` in its messages.
/// Every call runs boot 1 (the stick installs itself), boot 2 (slot 1 on trial comes up and
/// confirms) and boot 3 (slot 1 chosen with no tries left); a gate that sets `both_refused_boot`
/// adds boot 4 (a member digest mismatch leaves slot 1 unreadable and boots slot 0) and boot 5
/// (both slot headers damaged, the image in this file boots, and the attribute words stay).
/// `upgrade` runs after the install image is built and has installed itself, because what it
/// compares against is built by then. `cargo xtask update-boot` is this with the composed kernel,
/// archive and system manifest staged as a version 2 slot and its catalog.
pub(crate) fn confirm_an_upgrade(gate: &str, upgrade: impl FnOnce() -> Option<Upgrade>) -> bool {
    if !install::prepare() {
        return false;
    }
    if install::install_once().is_none() {
        return false;
    }
    let Some(upgrade) = upgrade() else {
        return false;
    };

    let disk = install::install_disk_path();
    if let Some(bytes) = &upgrade.old_chooser
        && !crate::rollback::write_esp_chooser(&disk, bytes)
    {
        return false;
    }
    let image = upgrade.image.clone().unwrap_or_else(|| {
        UpgradeImage::VersionOne(install::install_esp_dir().join("EFI/BOOT/BOOTX64.EFI"))
    });
    if !stage_an_upgrade(&disk, &image) {
        return false;
    }
    let total = if upgrade.both_refused_boot { 5 } else { 3 };

    eprintln!();
    eprintln!("--- boot 2 of {total}: the machine tries the upgrade, and the upgrade comes up ---");
    let sends = at_the_prompt(&upgrade.catalog_lines);
    let Some(trial) = install::boot(&install::empty_esp_dir(), true, &sends, "1 8 49", 300) else {
        eprintln!("{gate}: boot 2 never reached a prompt, so nothing was tested");
        return false;
    };

    let mut ok = true;
    for wanted in boot_two_wants() {
        if !trial.contains(wanted) {
            eprintln!("{gate}: boot 2's transcript is missing {wanted:?}");
            ok = false;
        }
    }
    // **A confirmation is not a wish.** The one refusal worth naming on its own, because its
    // symptom without this line is a passing gate on a machine that decided the slot number it was
    // handed named nothing.
    for line in &upgrade.catalog_lines {
        if !trial.contains(line.as_str()) {
            eprintln!("{gate}: boot 2's `jig list` does not show {line:?}");
            ok = false;
        }
    }
    for line in &upgrade.not_in_catalog {
        if trial.contains(line.as_str()) {
            eprintln!("{gate}: boot 2's `jig list` shows {line:?}, so slot 1 is not the upgrade");
            ok = false;
        }
    }
    if trial.contains("NOT confirmed") {
        eprintln!("{gate}: boot 2 refused to confirm the slot it booted from");
        ok = false;
    }

    eprintln!();
    eprintln!("--- boot 3 of {total}: the upgrade has no tries left, and is chosen anyway ---");
    let Some(kept) = install::boot(
        &install::empty_esp_dir(),
        true,
        &the_prompt_answers(),
        "1 8 49",
        300,
    ) else {
        return false;
    };
    for wanted in BOOT_THREE_WANTS {
        if !kept.contains(wanted) {
            eprintln!("{gate}: boot 3's transcript is missing {wanted:?}");
            ok = false;
        }
    }
    // **The whole promise in one assertion**, and it is the exact negative of `rollback`'s. A
    // machine that fell back to slot 0 here read a slot with no tries left as unbootable, which is
    // what it would have done if nothing had written the bit.
    if kept.contains("uefi_loader: starting boot slot 0") {
        eprintln!("{gate}: boot 3 fell back to slot 0; the confirmation did not stick");
        ok = false;
    }

    ok &= the_disk_agrees(gate, &disk);
    if upgrade.both_refused_boot {
        ok &= the_digest_refusal_boot(gate, &disk, &image, total);
        if !stage_an_upgrade(&disk, &image) {
            return false;
        }
        ok &= the_both_refused_boot(
            gate,
            &disk,
            total,
            &upgrade.catalog_lines,
            &upgrade.not_in_catalog,
        );
    }
    if ok {
        eprintln!("{gate}: PASS");
    }
    ok
}

/// **Each boot slot's first logical block address and raw attribute word**, in table order.
fn slot_attributes(gate: &str, disk: &std::path::Path) -> Option<Vec<(u64, u64)>> {
    let mut head = [0u8; PRIMARY_BYTES];
    if !read_table(disk, &mut head) {
        return None;
    }
    let Ok(table) = PartitionTable::parse(
        &head[LBA as usize..2 * LBA as usize],
        &head[2 * LBA as usize..],
    ) else {
        eprintln!("{gate}: the disk's table no longer parses");
        return None;
    };
    let slots: Vec<(u64, u64)> = table
        .partitions()
        .filter(|(_, p)| p.type_guid == MOHO_BOOT)
        .map(|(_, p)| (p.first_logical_block_address, p.attributes))
        .collect();
    if slots.len() != 2 {
        eprintln!("{gate}: expected two boot slots, found {}", slots.len());
        return None;
    }
    Some(slots)
}

/// Flip one byte of the disk at byte offset `at`.
fn flip_disk_byte(gate: &str, disk: &std::path::Path, at: u64) -> bool {
    use std::io::{Read, Seek, SeekFrom, Write};

    let Ok(mut file) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(disk)
    else {
        eprintln!("{gate}: could not open {} to flip a byte", disk.display());
        return false;
    };
    let mut byte = [0u8; 1];
    let flipped: std::io::Result<()> = (|| {
        file.seek(SeekFrom::Start(at))?;
        file.read_exact(&mut byte)?;
        byte[0] ^= 0x01;
        file.seek(SeekFrom::Start(at))?;
        file.write_all(&byte)?;
        file.flush()
    })();
    if let Err(e) = flipped {
        eprintln!("{gate}: could not flip a disk byte: {e}");
        return false;
    }
    true
}

/// **The digest refusal boot** (update-boot's boot 4): stage the upgrade again, flip one byte of
/// slot 1's kernel member, boot, and assert slot 1 is refused as unreadable and slot 0 boots.
fn the_digest_refusal_boot(
    gate: &str,
    disk: &std::path::Path,
    image: &UpgradeImage,
    total: u32,
) -> bool {
    if !stage_an_upgrade(disk, image) {
        return false;
    }
    let Some(slots) = slot_attributes(gate, disk) else {
        return false;
    };
    let at = slots[1].0 * LBA + boot_slot::SLOT_IMAGE_OFFSET;
    if !flip_disk_byte(gate, disk, at) {
        return false;
    }

    eprintln!();
    eprintln!("--- boot 4 of {total}: slot 1's kernel digest is wrong, so slot 0 boots ---");
    let Some(transcript) = install::boot(
        &install::empty_esp_dir(),
        true,
        &the_prompt_answers(),
        "1 8 49",
        300,
    ) else {
        eprintln!("{gate}: boot 4 never reached a prompt");
        return false;
    };
    let mut ok = true;
    for wanted in [
        "uefi_loader: boot slot 1: member digest mismatch",
        "uefi_loader: starting boot slot 0",
        install::SHELL_UP.as_str(),
        "1 8 49",
    ] {
        if !transcript.contains(wanted) {
            eprintln!("{gate}: boot 4's transcript is missing {wanted:?}");
            ok = false;
        }
    }
    let mut head = [0u8; PRIMARY_BYTES];
    if !read_table(disk, &mut head) {
        return false;
    }
    let Ok(table) = PartitionTable::parse(
        &head[LBA as usize..2 * LBA as usize],
        &head[2 * LBA as usize..],
    ) else {
        eprintln!("{gate}: the disk's table no longer parses after boot 4");
        return false;
    };
    let states = slot_states(&table);
    let [_, one] = states[..] else {
        eprintln!("{gate}: the disk no longer has two boot slots after boot 4");
        return false;
    };
    if one.priority != 0 {
        eprintln!(
            "{gate}: slot 1 should be priority 0 after a digest mismatch, found {}",
            one.priority
        );
        ok = false;
    }
    ok
}

/// **The both-refused boot** (update-boot's boot 5): both slot headers damaged on the disk, so the
/// chooser refuses both with no write and boots the image in this file, and the slots' attribute
/// words are unchanged. Its `jig list` shows the composed catalog from the new chooser's embedded
/// fallback image and none of the installing image's lines.
fn the_both_refused_boot(
    gate: &str,
    disk: &std::path::Path,
    total: u32,
    catalog_lines: &[String],
    not_in_catalog: &[String],
) -> bool {
    let Some(before) = slot_attributes(gate, disk) else {
        return false;
    };
    for &(first_logical_block_address, _) in &before {
        if !flip_disk_byte(gate, disk, first_logical_block_address * LBA) {
            return false;
        }
    }

    eprintln!();
    eprintln!(
        "--- boot 5 of {total}: both slot headers are damaged, and the image in this file boots ---"
    );
    let sends = at_the_prompt(catalog_lines);
    let Some(transcript) = install::boot(&install::empty_esp_dir(), true, &sends, "1 8 49", 300)
    else {
        eprintln!("{gate}: boot 5 never reached a prompt");
        return false;
    };
    let mut ok = true;
    for wanted in [
        "uefi_loader: boot slot 0: no slot header",
        "uefi_loader: boot slot 1: no slot header",
        "using the image in this file",
        install::SHELL_UP.as_str(),
        "1 8 49",
    ] {
        if !transcript.contains(wanted) {
            eprintln!("{gate}: boot 5's transcript is missing {wanted:?}");
            ok = false;
        }
    }
    for line in catalog_lines {
        if !transcript.contains(line.as_str()) {
            eprintln!("{gate}: boot 5's `jig list` does not show {line:?}");
            ok = false;
        }
    }
    for line in not_in_catalog {
        if transcript.contains(line.as_str()) {
            eprintln!(
                "{gate}: boot 5's `jig list` shows {line:?}, so the chooser on the ESP is not the new one"
            );
            ok = false;
        }
    }
    let Some(after) = slot_attributes(gate, disk) else {
        return false;
    };
    if after != before {
        eprintln!(
            "{gate}: a refused slot wrote to the partition table: {before:?} became {after:?}"
        );
        ok = false;
    }
    ok
}

/// **Read the bits back off the disk and say what they are**, which is the assertion a transcript
/// cannot make: the console says what the machine decided, and this says what it wrote down.
fn the_disk_agrees(gate: &str, disk: &std::path::Path) -> bool {
    let mut head = [0u8; PRIMARY_BYTES];
    if !read_table(disk, &mut head) {
        return false;
    }
    let Ok(table) = PartitionTable::parse(
        &head[LBA as usize..2 * LBA as usize],
        &head[2 * LBA as usize..],
    ) else {
        // The crash-consistency case showing up: a table this gate wrote and the machine rewrote
        // that no longer parses. Worth its own sentence rather than a generic failure, because the
        // confirming write is the second thing in this tree that rewrites a live partition table.
        eprintln!("{gate}: the disk's table no longer parses after the machine rewrote it");
        return false;
    };

    let states = slot_states(&table);
    let [zero, one] = states[..] else {
        eprintln!("{gate}: the disk no longer has two boot slots");
        return false;
    };
    eprintln!(
        "{gate}: slot 1 is priority {}, {} tries, {}successful",
        one.priority,
        one.tries,
        if one.successful { "" } else { "not " }
    );

    let mut ok = true;
    // Confirmed, with the try still spent and the priority still saying what was chosen and why.
    // `State::confirmed` zeroes tries rather than restoring them, so this is the same value the
    // rollback gate asserts with one bit different, which is the point.
    if one != State::on_trial(TRIAL_PRIORITY, 0).confirmed() {
        eprintln!("{gate}: slot 1 should be priority {TRIAL_PRIORITY}, 0 tries, successful");
        ok = false;
    }
    // And the image the machine no longer needs was not touched on the way past. A confirmation
    // that demoted the previous slot would leave a machine with nothing to fall back to.
    if zero != State::installed() {
        eprintln!("{gate}: slot 0 is no longer the state the install left it in");
        ok = false;
    }
    ok
}
