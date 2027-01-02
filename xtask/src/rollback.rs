//! **The rollback gate**: a deliberately doomed upgrade is installed, tried, and abandoned, and the
//! machine comes back on the image it had before, with nobody typing anything (rung 2b of milestone
//! 198 (a package manager, and the trivial install that makes a second customer possible)).
//! `crates/boot_slot`, `components/src/system_installer.rs` and `uefi_loader/src/chooser.rs` are
//! only as good as the three boots below. See nifeos/record:notes/boot-slots.md.
//!
//! **Killing the machine at the handoff is the test.** A kernel that wedges, a driver that spins
//! and a power cut are, to the disk, one event: the try was spent and nothing came back. The
//! upgrade is a **byte-for-byte copy of the working image**, so the header checksum cannot catch it
//! and only the spent try decides.

//! # The three boots
//! | | |
//! |---|---|
//! | 1 | the stick installs itself, exactly as `cargo xtask install-boot`'s first boot does |
//! | | *the host writes an upgrade into slot 1 and marks it on trial, above slot 0* |
//! | 2 | the machine picks slot 1, spends its one try, hands off, **and is killed at that instant** |
//! | 3 | the machine picks slot 0 and comes up, and slot 1 is never tried again |
//!
//! QEMU dying one instruction after `StartImage` is the hang and the power cut alike, and the
//! chooser cannot observe it for itself.

//! # What it asserts
//!
//! - Boot 2 says `starting boot slot 1`: **priority chose the upgrade over the running image**.
//! - Boot 3 says `starting boot slot 0` and never mentions slot 1: **the decrement reached the
//!   disk and survived a power cycle**.
//! - Boot 3 reaches a shell and reads the file `ext4_formatter` wrote: the fallback is a working machine.
//! - The disk, read afterwards by this gate, shows slot 1 at `tries=0, successful=0` with its
//!   **priority untouched**.

//! # EXAMPLES
//!
//! ```console
//! $ cargo xtask rollback-boot
//! --- the stick installs itself onto an empty NVMe disk ---
//!   install     : DONE. Remove the installation medium and reboot.
//! rollback-boot: slot 1 written from target/esp-install/EFI/BOOT/BOOTX64.EFI, on trial
//!                priority 3, 1 try; slot 0 stays at priority 2, confirmed
//! --- boot 2 of 3: the machine tries the upgrade, and the upgrade never comes up ---
//! uefi_loader: boot slots on one disk, 2 of them
//! uefi_loader: starting boot slot 1
//! rollback-boot: killed at the handoff, which is what a hang looks like to the disk
//! --- boot 3 of 3: nobody touched anything ---
//! uefi_loader: starting boot slot 0
//! $ wc made-on-target
//!   1 8 49
//! rollback-boot: slot 1 is priority 3, 0 tries, not successful
//! rollback-boot: PASS
//! ```

//! # BUGS
//!
//! - The upgrade is written by this gate, not by nife, through the installer's own crates.
//! - One try, not three; `cargo test -p boot_slot` covers the counting.
//! - It proves nothing about a real firmware, the same caveat `install-boot` carries.
//! - The power cut is at the handoff, not during the table write (`uefi_loader/src/chooser.rs`).
//! - It takes several minutes under TCG, so it is not in `script/test`'s default legs.
//! - The tables it reads are not checked against the image's size (`check_disk_size`).

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use boot_slot::{SlotHeader, State};
use chooser_replacement::FlushableSectorDevice;
use globally_unique_id_partition_table as gpt;
use gpt::{Entry, PartitionTable};

use crate::install;

/// A boot slot's partition type, from the binary interface's value.
const MOHO_BOOT: uuid::Uuid = uuid::Uuid::from_u128(moho_abi::partition_type::MOHO_BOOT);

/// The logical block size the installer writes and this gate reads. Its own `BUGS` has the note.
pub(crate) const LBA: u64 = 512;

/// LBA 0 through 33: the protective MBR, the primary header and the whole entry array.
pub(crate) const PRIMARY_BYTES: usize = 34 * LBA as usize;

/// **The priority the staged upgrade is written at**, above the install's own 2 so that the chooser
/// prefers it. Three rather than fifteen for the reason `boot_slot::INSTALLED_PRIORITY` gives: the
/// range is there to be walked up.
pub(crate) const TRIAL_PRIORITY: u8 = 3;

/// **How many tries the staged upgrade gets.** One, so the gate is three boots rather than five;
/// see `BUGS`.
pub(crate) const TRIAL_TRIES: u8 = 1;

/// **What a gate stages into slot 1**: a version 1 image file, or a version 2 slot's three files
/// and the new chooser to install on the EFI system partition before the slot is written.
#[derive(Clone)]
pub(crate) enum UpgradeImage {
    VersionOne(PathBuf),
    VersionTwo {
        kernel: PathBuf,
        archive: PathBuf,
        manifest: PathBuf,
        /// The new chooser's file: the composed image's `esp/EFI/BOOT/BOOTX64.EFI`.
        chooser: PathBuf,
    },
}

/// **The EFI system partition as a sector device**: 512-byte sectors inside the disk file,
/// starting at `first_sector`.
struct EspDevice<'a> {
    file: &'a mut std::fs::File,
    first_sector: u64,
    sector_count: u64,
}

impl EspDevice<'_> {
    fn byte_offset(&self, index: u64) -> Result<u64, std::io::Error> {
        if index >= self.sector_count {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "sector past the EFI system partition",
            ));
        }
        Ok((self.first_sector + index) * LBA)
    }
}

impl file_allocation_table::SectorDevice for EspDevice<'_> {
    type Error = std::io::Error;

    fn sector_size(&self) -> file_allocation_table::SectorSize {
        file_allocation_table::SectorSize::Bytes512
    }

    fn read_sector(&mut self, index: u64, buffer: &mut [u8]) -> Result<(), std::io::Error> {
        let offset = self.byte_offset(index)?;
        self.file.seek(SeekFrom::Start(offset))?;
        self.file.read_exact(buffer)
    }
}

impl file_allocation_table::WritableSectorDevice for EspDevice<'_> {
    fn write_sector(&mut self, index: u64, buffer: &[u8]) -> Result<(), std::io::Error> {
        let offset = self.byte_offset(index)?;
        self.file.seek(SeekFrom::Start(offset))?;
        self.file.write_all(buffer)
    }
}

impl chooser_replacement::FlushableSectorDevice for EspDevice<'_> {
    fn flush(&mut self) -> Result<(), std::io::Error> {
        self.file.sync_data()
    }
}

/// **The EFI system partition's entry**, if the table holds exactly one.
fn esp_partition(parts: &[Entry]) -> Option<&Entry> {
    let mut found: Option<&Entry> = None;
    let mut count = 0usize;
    for part in parts {
        if part.type_guid == gpt::guid::types::EFI_SYSTEM {
            found = Some(part);
            count += 1;
        }
    }
    if count == 1 {
        return found;
    }
    if count == 0 {
        eprintln!("rollback-boot: the installed disk has no EFI system partition");
    } else {
        eprintln!(
            "rollback-boot: the installed disk has {count} EFI system partitions, expected one"
        );
    }
    None
}

/// **The gate.** `true` only if the machine went back to slot 0 on its own.
pub(crate) fn rollback_boot() -> bool {
    if !install::prepare() {
        return false;
    }
    if install::install_once().is_none() {
        return false;
    }

    let disk = install::install_disk_path();
    let boot_file = install::install_esp_dir().join("EFI/BOOT/BOOTX64.EFI");
    if !stage_an_upgrade(&disk, &UpgradeImage::VersionOne(boot_file)) {
        return false;
    }

    eprintln!();
    eprintln!("--- boot 2 of 3: the machine tries the upgrade, and the upgrade never comes up ---");
    let Some(trial) = install::boot(
        &install::empty_esp_dir(),
        true,
        &[],
        // The instant of the handoff. `boot` kills the machine the moment this appears, which from
        // the disk's point of view is indistinguishable from the image hanging: the try is already
        // spent and nothing ever comes back.
        "uefi_loader: starting boot slot 1",
        300,
    ) else {
        eprintln!("rollback-boot: the machine never chose the upgrade, so nothing was tested");
        return false;
    };
    eprintln!();
    eprintln!("rollback-boot: killed at the handoff, which is what a hang looks like to the disk");

    let mut ok = true;
    if !trial.contains("uefi_loader: boot slots on one disk, 2 of them") {
        eprintln!("rollback-boot: boot 2 did not find the boot slots");
        ok = false;
    }

    eprintln!();
    eprintln!("--- boot 3 of 3: nobody touched anything ---");
    let Some(back) = install::boot(
        &install::empty_esp_dir(),
        true,
        &[
            install::ls_at_the_prompt()[0],
            install::ls_at_the_prompt()[1],
            ("made-on-target", "wc made-on-target\r"),
        ],
        "1 8 49",
        300,
    ) else {
        return false;
    };

    for wanted in [
        // The fallback happened, and it happened by itself.
        "uefi_loader: starting boot slot 0",
        "uefi_loader: started from boot slot 0",
        // And what it fell back to is a working machine rather than a different line of output.
        crate::install::SHELL_UP.as_str(),
        "1 8 49",
    ] {
        if !back.contains(wanted) {
            eprintln!("rollback-boot: boot 3's transcript is missing {wanted:?}");
            ok = false;
        }
    }
    // **The whole promise in one assertion.** A machine that tried the dead upgrade again would
    // have spent a try it did not have, which would mean the decrement never reached the disk.
    if back.contains("uefi_loader: starting boot slot 1") {
        eprintln!("rollback-boot: boot 3 tried the upgrade again; the decrement did not stick");
        ok = false;
    }

    ok &= the_disk_agrees(&disk);
    if ok {
        eprintln!("rollback-boot: PASS");
    }
    ok
}

/// **Write an upgrade into slot 1 and mark it on trial**, which is what an upgrader will one day
/// do on a running machine and what this gate does from the host instead.
///
/// The bytes and the bits both go through the same crates the installer uses, so this is the real
/// format and not a second spelling of it.
pub(crate) fn stage_an_upgrade(disk: &Path, image: &UpgradeImage) -> bool {
    let Ok(mut file) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(disk)
    else {
        eprintln!("rollback-boot: could not open {}", disk.display());
        return false;
    };

    let mut head = [0u8; PRIMARY_BYTES];
    if file.read_exact(&mut head).is_err() {
        eprintln!("rollback-boot: could not read the partition table");
        return false;
    }

    // Everything that has to survive the rebuild, taken before the borrow: the table is rebuilt
    // from its own decoded entries, so the disk's identity and geometry come from the old one.
    let (disk_guid, block_count, mut parts, slots) = {
        let Some((table, parts, slots)) = installed_table(&head) else {
            return false;
        };
        (table.disk_guid(), table.block_count(), parts, slots)
    };

    let [_, second] = slots[..] else {
        eprintln!(
            "rollback-boot: expected two boot slots on the installed disk, found {}",
            slots.len()
        );
        return false;
    };
    let partition_size_bytes =
        (parts[second].last_logical_block_address - parts[second].first_logical_block_address + 1)
            * LBA;
    let esp = match image {
        UpgradeImage::VersionOne(_) => None,
        UpgradeImage::VersionTwo { .. } => match esp_partition(&parts) {
            Some(entry) => Some(*entry),
            None => return false,
        },
    };
    if !stage_image_bytes(
        &mut file,
        parts[second].first_logical_block_address,
        image,
        partition_size_bytes,
        esp.as_ref(),
    ) {
        return false;
    }

    // And the state: on trial, above the running image.
    parts[second].attributes =
        State::on_trial(TRIAL_PRIORITY, TRIAL_TRIES).into_attributes(parts[second].attributes);

    let mut array = [0u8; gpt::ENTRY_ARRAY_BYTES];
    let Ok(table) =
        PartitionTable::create(disk_guid, LBA as usize, block_count, &parts, &mut array)
    else {
        eprintln!("rollback-boot: could not rebuild the partition table");
        return false;
    };
    if !write_table_back(&mut file, &table) {
        return false;
    }

    eprintln!();
    match image {
        UpgradeImage::VersionOne(boot_file) => eprintln!(
            "rollback-boot: slot 1 written from {}, on trial",
            boot_file.display()
        ),
        UpgradeImage::VersionTwo {
            kernel,
            archive,
            manifest,
            chooser: _,
        } => eprintln!(
            "rollback-boot: slot 1 written as version 2 from {}, {}, {}, on trial",
            kernel.display(),
            archive.display(),
            manifest.display()
        ),
    }
    eprintln!(
        "               priority {TRIAL_PRIORITY}, {TRIAL_TRIES} try; slot 0 stays at priority \
         {}, confirmed",
        State::installed().priority
    );
    true
}

/// Write `image` into the slot at `first_logical_block_address`, refusing before any write when
/// the files or the version 2 layout are refused. A version 2 slot replaces the installed chooser
/// on the ESP first and reads it back before writing the slot.
fn stage_image_bytes(
    file: &mut std::fs::File,
    first_logical_block_address: u64,
    image: &UpgradeImage,
    partition_size_bytes: u64,
    esp: Option<&Entry>,
) -> bool {
    match image {
        UpgradeImage::VersionOne(boot_file) => {
            let Some(bytes) = read_upgrade_file(boot_file) else {
                return false;
            };
            write_slot_image(file, first_logical_block_address, &bytes)
        }
        UpgradeImage::VersionTwo {
            kernel,
            archive,
            manifest,
            chooser,
        } => {
            let Some(esp) = esp else {
                eprintln!(
                    "rollback-boot: the installed disk has no EFI system partition for the chooser"
                );
                return false;
            };
            let Some(kernel) = read_upgrade_file(kernel) else {
                return false;
            };
            let Some(archive) = read_upgrade_file(archive) else {
                return false;
            };
            let Some(manifest) = read_upgrade_file(manifest) else {
                return false;
            };
            let bytes =
                match version_two_slot_bytes(&kernel, &archive, &manifest, partition_size_bytes) {
                    Ok(bytes) => bytes,
                    Err(complaint) => {
                        eprintln!("rollback-boot: {complaint}");
                        return false;
                    }
                };
            let Some(chooser_bytes) = read_upgrade_file(chooser) else {
                return false;
            };
            let sector_count = esp.last_logical_block_address - esp.first_logical_block_address + 1;
            let replacement = {
                let mut device = EspDevice {
                    file: &mut *file,
                    first_sector: esp.first_logical_block_address,
                    sector_count,
                };
                chooser_replacement::ensure_reads_version_2(&mut device, &chooser_bytes)
            };
            match replacement {
                Ok(chooser_replacement::Outcome::Replaced) => {
                    eprintln!("rollback-boot: replaced the installed chooser with the new chooser");
                }
                Ok(chooser_replacement::Outcome::AlreadyReadsVersion2) => eprintln!(
                    "rollback-boot: the installed chooser already reads slot header version 2"
                ),
                Ok(_) => {
                    eprintln!("rollback-boot: the chooser replacement returned no outcome");
                    return false;
                }
                Err(error) => {
                    eprintln!("rollback-boot: the installed chooser was not replaced: {error}");
                    return false;
                }
            }
            let read_back = {
                let mut device = EspDevice {
                    file: &mut *file,
                    first_sector: esp.first_logical_block_address,
                    sector_count,
                };
                chooser_replacement::read_chooser(&mut device)
            };
            match read_back {
                Ok(bytes) if bytes == chooser_bytes => {}
                Ok(_) => {
                    eprintln!(
                        "rollback-boot: the ESP chooser does not read back as the new chooser"
                    );
                    return false;
                }
                Err(error) => {
                    eprintln!("rollback-boot: the ESP chooser could not be read back: {error}");
                    return false;
                }
            }
            write_slot_bytes(file, first_logical_block_address, &bytes)
        }
    }
}

/// Read one upgrade file, saying why when it cannot be read.
fn read_upgrade_file(path: &Path) -> Option<Vec<u8>> {
    match std::fs::read(path) {
        Ok(bytes) => Some(bytes),
        Err(e) => {
            eprintln!("rollback-boot: could not read {}: {e}", path.display());
            None
        }
    }
}

/// **Write `bytes` over the installed chooser on `disk`'s EFI system partition.** The gate's
/// setup helper for an old chooser that does not read version 2 slot headers.
pub(crate) fn write_esp_chooser(disk: &Path, bytes: &[u8]) -> bool {
    let Ok(mut file) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(disk)
    else {
        eprintln!(
            "rollback-boot: could not open {} to write the old chooser",
            disk.display()
        );
        return false;
    };
    let mut head = [0u8; PRIMARY_BYTES];
    if file.read_exact(&mut head).is_err() {
        eprintln!("rollback-boot: could not read the partition table");
        return false;
    }
    let Some((_, parts, _)) = installed_table(&head) else {
        return false;
    };
    let Some(esp) = esp_partition(&parts) else {
        return false;
    };
    let sector_count = esp.last_logical_block_address - esp.first_logical_block_address + 1;
    let device = EspDevice {
        file: &mut file,
        first_sector: esp.first_logical_block_address,
        sector_count,
    };
    let mut volume =
        match file_allocation_table::WritableVolume::open(device, file_allocation_table::NoClock) {
            Ok(volume) => volume,
            Err(error) => {
                eprintln!("rollback-boot: could not open the EFI system partition: {error}");
                return false;
            }
        };
    let result: Result<(), String> = (|| {
        let entry = volume
            .get_mut()
            .lookup(chooser_replacement::CHOOSER_PATH)
            .map_err(|error| format!("look up the chooser: {error}"))?;
        {
            let mut writer = volume
                .open_file_writer(&entry)
                .map_err(|error| format!("open the chooser: {error}"))?;
            let mut written = 0usize;
            while written < bytes.len() {
                let n = writer
                    .write(&bytes[written..])
                    .map_err(|error| format!("write the chooser: {error}"))?;
                if n == 0 {
                    return Err("write the chooser: a write accepted no byte".to_string());
                }
                written += n;
            }
            writer
                .set_len(bytes.len() as u32)
                .map_err(|error| format!("set the chooser length: {error}"))?;
        }
        volume
            .mark_clean()
            .map_err(|error| format!("mark the volume clean: {error}"))?;
        Ok(())
    })();
    match result {
        Ok(()) => {
            let mut device = volume.into_device();
            match device.flush() {
                Ok(()) => {
                    eprintln!("rollback-boot: wrote the old chooser into the ESP");
                    true
                }
                Err(error) => {
                    eprintln!("rollback-boot: could not flush the old chooser: {error}");
                    false
                }
            }
        }
        Err(complaint) => {
            eprintln!("rollback-boot: could not write the old chooser: {complaint}");
            false
        }
    }
}

/// **The version 2 slot bytes for three files**: the 4096-byte header block, then each member at
/// its aligned offset with zero padding, no longer than `partition_size_bytes`.
fn version_two_slot_bytes(
    kernel: &[u8],
    archive: &[u8],
    manifest: &[u8],
    partition_size_bytes: u64,
) -> Result<Vec<u8>, String> {
    let words = crate::measure::loader_digest_words(archive)
        .ok_or("the archive carries no progenitor or no program measurements table")?;
    let digests = measured_boot::loader_digests::parse(&words)
        .map_err(|refusal| format!("the archive's loader digests do not parse: {refusal:?}"))?;
    let contents: [&[u8]; 3] = [kernel, archive, manifest];
    let mut members = [boot_slot::members::Member {
        tag: boot_slot::members::MemberTag::Kernel,
        offset: 0,
        length: 0,
        digest: [0; 32],
    }; boot_slot::members::MEMBER_COUNT];
    let mut next = boot_slot::SLOT_IMAGE_OFFSET;
    for (i, (tag, bytes)) in boot_slot::members::MemberTag::ALL
        .into_iter()
        .zip(contents)
        .enumerate()
    {
        if bytes.is_empty() {
            return Err(format!("the {tag:?} member is empty"));
        }
        let length = bytes.len() as u64;
        let end = next
            .checked_add(length)
            .ok_or_else(|| format!("the {tag:?} member's end overflows"))?;
        if end > partition_size_bytes {
            return Err(format!(
                "the {tag:?} member ends at {end} bytes, past the {partition_size_bytes}-byte \
                 partition"
            ));
        }
        members[i] = boot_slot::members::Member {
            tag,
            offset: next,
            length,
            digest: measured_boot::sha256(bytes),
        };
        next = end
            .checked_add(boot_slot::SLOT_IMAGE_OFFSET - 1)
            .ok_or_else(|| format!("the {tag:?} member's offset overflows"))?
            / boot_slot::SLOT_IMAGE_OFFSET
            * boot_slot::SLOT_IMAGE_OFFSET;
    }
    let header = boot_slot::members::MemberHeader {
        members,
        progenitor: digests.progenitor,
        base: digests.base,
    };
    let mut block = [0u8; boot_slot::SLOT_IMAGE_OFFSET as usize];
    header
        .encode(&mut block, partition_size_bytes)
        .map_err(|refusal| refusal.phrase().to_string())?;
    let end = members[2]
        .offset
        .checked_add(members[2].length)
        .ok_or_else(|| "the last member's end overflows".to_string())?;
    let total =
        usize::try_from(end).map_err(|_| "the slot is too large for this host".to_string())?;
    let mut slot = vec![0u8; total];
    slot[..block.len()].copy_from_slice(&block);
    for (member, bytes) in members.iter().zip(contents) {
        let at = usize::try_from(member.offset)
            .map_err(|_| "a member offset is too large for this host".to_string())?;
        slot[at..at + bytes.len()].copy_from_slice(bytes);
    }
    Ok(slot)
}

/// **The installed disk's table, its entries, and which of them are boot slots**, from the head of
/// the disk. `None` after saying why the disk is not one this gate can stage onto.
fn installed_table(
    head: &[u8; PRIMARY_BYTES],
) -> Option<(PartitionTable<'_>, Vec<Entry>, Vec<usize>)> {
    let Ok(table) = PartitionTable::parse(
        &head[LBA as usize..2 * LBA as usize],
        &head[2 * LBA as usize..],
    ) else {
        eprintln!("rollback-boot: the installed disk has no readable partition table");
        return None;
    };
    let mut parts: Vec<Entry> = Vec::new();
    let mut slots: Vec<usize> = Vec::new();
    for (index, part) in table.partitions() {
        if index != parts.len() {
            eprintln!("rollback-boot: the installed disk's entries are not contiguous");
            return None;
        }
        if part.type_guid == MOHO_BOOT {
            slots.push(parts.len());
        }
        parts.push(part);
    }
    Some((table, parts, slots))
}

/// **The image into the slot at `first_logical_block_address`, header first.** Written in the order the installer
/// writes it so that a failure here looks like the failure there.
fn write_slot_image(
    file: &mut std::fs::File,
    first_logical_block_address: u64,
    image: &[u8],
) -> bool {
    let mut header = vec![0u8; boot_slot::SLOT_IMAGE_OFFSET as usize];
    if !SlotHeader::of(image).encode(&mut header) {
        eprintln!("rollback-boot: could not encode the slot header");
        return false;
    }
    let written = file
        .seek(SeekFrom::Start(first_logical_block_address * LBA))
        .and_then(|_| file.write_all(&header))
        .and_then(|()| file.write_all(image));
    if let Err(e) = written {
        eprintln!("rollback-boot: could not write slot 1: {e}");
        return false;
    }
    true
}

/// **Write raw slot bytes at `first_logical_block_address`**, which already carry their header.
fn write_slot_bytes(
    file: &mut std::fs::File,
    first_logical_block_address: u64,
    bytes: &[u8],
) -> bool {
    let written = file
        .seek(SeekFrom::Start(first_logical_block_address * LBA))
        .and_then(|_| file.write_all(bytes));
    if let Err(e) = written {
        eprintln!("rollback-boot: could not write slot 1: {e}");
        return false;
    }
    true
}

/// **The rebuilt table back onto the disk**: the primary header, both entry arrays, and the
/// backup header, then a flush.
fn write_table_back(file: &mut std::fs::File, table: &PartitionTable) -> bool {
    let mut block = [0u8; LBA as usize];
    if table.write_primary_header(&mut block).is_err() {
        eprintln!("rollback-boot: could not build the primary header");
        return false;
    }
    let mut put = |at: u64, bytes: &[u8]| -> bool {
        file.seek(SeekFrom::Start(at * LBA))
            .and_then(|_| file.write_all(bytes))
            .is_ok()
    };
    if !put(gpt::PRIMARY_HEADER_LOGICAL_BLOCK_ADDRESS, &block)
        || !put(
            table.primary_entry_array_logical_block_address(),
            table.entry_array(),
        )
        || !put(
            table.backup_entry_array_logical_block_address(),
            table.entry_array(),
        )
    {
        eprintln!("rollback-boot: could not write the partition table back");
        return false;
    }
    let mut backup = [0u8; LBA as usize];
    if table.write_backup_header(&mut backup).is_err()
        || !put(table.backup_header_logical_block_address(), &backup)
        || file.flush().is_err()
    {
        eprintln!("rollback-boot: could not write the backup header");
        return false;
    }
    true
}

/// **Read the bits back off the disk and say what they are**, which is the assertion a transcript
/// cannot make: the console says what the machine decided, and this says what it wrote down.
fn the_disk_agrees(disk: &Path) -> bool {
    let Ok(mut file) = std::fs::File::open(disk) else {
        eprintln!("rollback-boot: could not reopen {}", disk.display());
        return false;
    };
    let mut head = [0u8; PRIMARY_BYTES];
    if file.read_exact(&mut head).is_err() {
        eprintln!("rollback-boot: could not read the partition table back");
        return false;
    }
    let Ok(table) = PartitionTable::parse(
        &head[LBA as usize..2 * LBA as usize],
        &head[2 * LBA as usize..],
    ) else {
        // Worth naming rather than folding into a generic failure: a table this gate wrote and the
        // machine rewrote that no longer parses is the crash-consistency BUGS entry showing up.
        eprintln!("rollback-boot: the disk's table no longer parses after the machine rewrote it");
        return false;
    };

    let states: Vec<State> = slot_states(&table);
    let [zero, one] = states[..] else {
        eprintln!("rollback-boot: the disk no longer has two boot slots");
        return false;
    };
    eprintln!(
        "rollback-boot: slot 1 is priority {}, {} tries, {}successful",
        one.priority,
        one.tries,
        if one.successful { "" } else { "not " }
    );

    let mut ok = true;
    // The try was spent, and nothing else about the slot was.
    if one != State::on_trial(TRIAL_PRIORITY, 0) {
        eprintln!(
            "rollback-boot: slot 1 should be priority {TRIAL_PRIORITY}, 0 tries, not successful"
        );
        ok = false;
    }
    // And the image the machine fell back to was not touched on the way past.
    if zero != State::installed() {
        eprintln!("rollback-boot: slot 0 is no longer the state the install left it in");
        ok = false;
    }
    ok
}

/// **Every boot slot's state, in table order**, which is the order `uefi_loader`'s chooser counts
/// them in and therefore the order a slot number means.
///
/// Shared by this gate and `confirm`'s, which assert opposite things about the same bits.
pub(crate) fn slot_states(table: &PartitionTable) -> Vec<State> {
    table
        .partitions()
        .filter(|(_, p)| p.type_guid == MOHO_BOOT)
        .map(|(_, p)| State::from_attributes(p.attributes))
        .collect()
}

/// **Read the primary partition table off an installed disk**, for a gate checking what the machine
/// wrote down rather than what it said.
pub(crate) fn read_table(disk: &Path, out: &mut [u8; PRIMARY_BYTES]) -> bool {
    let Ok(mut file) = std::fs::File::open(disk) else {
        eprintln!("could not reopen {}", disk.display());
        return false;
    };
    if file.read_exact(out).is_err() {
        eprintln!("could not read the partition table back");
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use boot_slot::members::{MemberTag, ParsedHeader};

    use super::*;

    const PARTITION: u64 = 64 << 20;

    fn pack(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut image = vec![0u8; nifefs::image_size(files)];
        nifefs::write_image(files, &mut image).expect("packs");
        image
    }

    fn archive() -> Vec<u8> {
        pack(&[
            (measured_boot::PROGENITOR, b"a progenitor"),
            (measured_boot::PROGRAM_MEASUREMENTS, b"swish sha256:..."),
        ])
    }

    #[test]
    fn a_version_two_slot_parses_and_its_members_hash_to_their_digests() {
        let kernel = b"the kernel bytes";
        let archive = archive();
        let manifest = b"progenitor: progenitor\n";
        let slot = version_two_slot_bytes(kernel, &archive, manifest, PARTITION).expect("builds");
        let ParsedHeader::Two(header) =
            boot_slot::members::parse(&slot[..4096], PARTITION).expect("parses")
        else {
            panic!("expected a version 2 header");
        };
        let want_tags = [MemberTag::Kernel, MemberTag::Archive, MemberTag::Manifest];
        let want_bytes: [&[u8]; 3] = [kernel, &archive, manifest];
        let mut expected_offset = boot_slot::SLOT_IMAGE_OFFSET;
        for (i, (m, want)) in header.members.iter().zip(want_bytes).enumerate() {
            assert_eq!(m.tag, want_tags[i]);
            assert_eq!(m.offset, expected_offset);
            assert_eq!(m.offset % boot_slot::SLOT_IMAGE_OFFSET, 0);
            assert_eq!(m.length, want.len() as u64);
            let at = m.offset as usize;
            let member = &slot[at..at + want.len()];
            assert_eq!(measured_boot::sha256(member), m.digest);
            expected_offset = (m.offset + m.length).div_ceil(4096) * 4096;
        }
        let words = crate::measure::loader_digest_words(&archive).expect("both entries");
        let want = measured_boot::loader_digests::parse(&words).expect("parses");
        assert_eq!(header.progenitor, want.progenitor);
        assert_eq!(header.base, want.base);
    }

    #[test]
    fn flipping_one_member_byte_breaks_its_digest() {
        let kernel = b"the kernel bytes";
        let archive = archive();
        let manifest = b"manifest";
        let slot = version_two_slot_bytes(kernel, &archive, manifest, PARTITION).expect("builds");
        let ParsedHeader::Two(header) =
            boot_slot::members::parse(&slot[..4096], PARTITION).expect("parses")
        else {
            panic!("expected a version 2 header");
        };
        let member = header.members[0];
        let at = member.offset as usize;
        let mut bytes = slot[at..at + member.length as usize].to_vec();
        bytes[0] ^= 0x01;
        assert_ne!(measured_boot::sha256(&bytes), member.digest);
    }

    #[test]
    fn a_member_that_does_not_fit_or_an_archive_missing_an_entry_is_refused() {
        let kernel = b"the kernel bytes";
        let archive = archive();
        let manifest = b"manifest";
        // The archive ends past a partition that holds only the header and the kernel.
        assert!(version_two_slot_bytes(kernel, &archive, manifest, 4096 + 16).is_err());
        let no_table = pack(&[(measured_boot::PROGENITOR, b"a progenitor")]);
        assert!(version_two_slot_bytes(kernel, &no_table, manifest, PARTITION).is_err());
        let no_progenitor = pack(&[(measured_boot::PROGRAM_MEASUREMENTS, b"swish sha256:...")]);
        assert!(version_two_slot_bytes(kernel, &no_progenitor, manifest, PARTITION).is_err());
    }
}
