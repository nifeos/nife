//! **What a vouch lists before it asks**: the manifest note's asks and the `OWNER_GRANTS` note's,
//! in the same words `jig install` prints (decision 339, F3 A). The shell asks the owner once, as
//! the prompt's owner says yes to an install.
//!
//! Name: provisional, minted 2026-12-17 (UTC) by lane/4830-vouched-asks.

use super::running::{NOTE_HEAD, NOTE_SEGMENT};
use super::*;

static mut ZONES: [[u8; moho_abi::capability_manifest_note::MAXIMUM_ZONE_BYTES];
    moho_abi::capability_manifest_note::MAXIMUM_ZONES] = [[0;
    moho_abi::capability_manifest_note::MAXIMUM_ZONE_BYTES];
    moho_abi::capability_manifest_note::MAXIMUM_ZONES];
static mut ZONE_LENGTHS: [u8; moho_abi::capability_manifest_note::MAXIMUM_ZONES] =
    [0; moho_abi::capability_manifest_note::MAXIMUM_ZONES];

/// What the notes of the open file asked: the manifest's network and service, its zones (in
/// [`ZONES`]) and the owner-granted fields, with the two notes merged as an image's are.
struct Asked {
    network: bool,
    service: bool,
    zone_count: usize,
    owner: moho_abi::capability_manifest_note::OwnerGrants,
}

/// Read the notes of the open file `handle` into [`Asked`], refusing a note that cannot be read as
/// an image's is.
fn read_asks(dir: u64, handle: u64, size: u64) -> Result<Asked, program_table::ImageRefusal> {
    use program_table::ImageRefusal::Unreadable;
    // SAFETY: this shell is one thread, and these statics are used here and nowhere else, so no
    // other reference to any of them is live.
    let head = unsafe { &mut *core::ptr::addr_of_mut!(NOTE_HEAD) };
    // SAFETY: as above; a distinct static, so the borrows do not alias.
    let seg_buf = unsafe { &mut *core::ptr::addr_of_mut!(NOTE_SEGMENT) };
    // SAFETY: as above, for the zone table.
    let zones = unsafe { &mut *core::ptr::addr_of_mut!(ZONES) };
    // SAFETY: as above, for the zone lengths.
    let lengths = unsafe { &mut *core::ptr::addr_of_mut!(ZONE_LENGTHS) };
    let head_len = (size as usize).min(head.len());
    if running::read_at(dir, handle, 0, &mut head[..head_len]).is_none() {
        return Err(Unreadable);
    }
    let mut manifest = None;
    let mut owner = moho_abi::capability_manifest_note::OwnerGrants::NONE;
    let mut service = false;
    let mut zone_count = 0usize;
    if let Ok(segs) = static_elf::NoteSegments::from_head(&head[..head_len]) {
        let mut manifest_search = static_elf::NoteSearch::new(
            moho_abi::capability_manifest_note::OWNER,
            moho_abi::capability_manifest_note::MANIFEST,
        );
        let mut owner_search = static_elf::NoteSearch::new(
            moho_abi::capability_manifest_note::OWNER,
            moho_abi::capability_manifest_note::OWNER_GRANTS,
        );
        for seg in segs {
            let r = seg.range(size as usize).map_err(|_| Unreadable)?;
            let len = r.len();
            if len > seg_buf.len()
                || running::read_at(dir, handle, r.start as u64, &mut seg_buf[..len]).is_none()
            {
                return Err(Unreadable);
            }
            if let Some(d) = manifest_search
                .segment(&seg_buf[..len], seg.alignment())
                .map_err(|_| Unreadable)?
            {
                manifest =
                    Some(moho_abi::capability_manifest_note::decode(d).map_err(|_| Unreadable)?);
                service =
                    moho_abi::capability_manifest_note::asks_service(d).map_err(|_| Unreadable)?;
                let asked = moho_abi::capability_manifest_note::zones(d).map_err(|_| Unreadable)?;
                zone_count = 0;
                for zone in asked
                    .iter()
                    .take(moho_abi::capability_manifest_note::MAXIMUM_ZONES)
                {
                    let at = zone_count;
                    zones[at][..zone.len()].copy_from_slice(zone);
                    lengths[at] = zone.len() as u8;
                    zone_count += 1;
                }
            }
            if let Some(d) = owner_search
                .segment(&seg_buf[..len], seg.alignment())
                .map_err(|_| Unreadable)?
            {
                owner = moho_abi::capability_manifest_note::decode_owner_grants(d)
                    .map_err(|_| Unreadable)?;
            }
        }
    }
    let mut m = manifest.unwrap_or(program_table::NO_NOTE_MANIFEST);
    owner.merge(&mut m);
    Ok(Asked {
        network: m.network,
        service,
        zone_count,
        owner,
    })
}

/// **Print the asks of the open file `handle` named `path`**, returning whether there were any. A
/// manifest or `OWNER_GRANTS` note that cannot be read is refused, as an image's is. The zones are
/// copied into this module's static table before the segment buffer is overwritten.
pub(super) fn print_asks(
    dir: u64,
    handle: u64,
    size: u64,
    path: &[u8],
) -> Result<bool, program_table::ImageRefusal> {
    let asked = read_asks(dir, handle, size)?;
    // SAFETY: this shell is one thread, and no other reference to either static is live here.
    let zones = unsafe { &*core::ptr::addr_of!(ZONES) };
    // SAFETY: as above, for the zone lengths.
    let lengths = unsafe { &*core::ptr::addr_of!(ZONE_LENGTHS) };
    let any = asked.network || asked.service || asked.zone_count > 0 || !asked.owner.is_empty();
    if !any {
        return Ok(false);
    }
    print(b"  ");
    print(path);
    print(b" asks for:\n");
    let line = |what: installed_programs::Granted<'_>| {
        print(b"    ");
        installed_programs::write_grant(what, &mut print);
        print(b"\n");
    };
    if asked.network {
        line(installed_programs::Granted::Network);
    }
    for at in 0..asked.zone_count {
        let zone = core::str::from_utf8(&zones[at][..lengths[at] as usize]).unwrap_or("");
        line(installed_programs::Granted::Zone(zone));
    }
    if asked.service {
        line(installed_programs::Granted::Service);
    }
    if asked.owner.reboot {
        line(installed_programs::Granted::Reboot);
    }
    if asked.owner.sync {
        line(installed_programs::Granted::Sync);
    }
    if asked.owner.installer {
        line(installed_programs::Granted::Installer);
    }
    if asked.owner.catalog {
        line(installed_programs::Granted::Catalog);
    }
    match asked.owner.index_store {
        moho_abi::grant::IndexStoreDeclaration::Forbidden => {}
        moho_abi::grant::IndexStoreDeclaration::ReadOnly => {
            line(installed_programs::Granted::IndexStore(
                installed_programs::DirectoryRights::R,
            ));
        }
        moho_abi::grant::IndexStoreDeclaration::ReadWrite => {
            line(installed_programs::Granted::IndexStore(
                installed_programs::DirectoryRights::RW,
            ));
        }
    }
    if asked.owner.activation_directory {
        line(installed_programs::Granted::ActivationDirectory);
    }
    if asked.owner.console_input {
        line(installed_programs::Granted::ConsoleInput);
    }
    Ok(true)
}
