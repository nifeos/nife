#![doc = include_str!("lib.md")]
//! Name: provisional, minted 2026-10-29 (UTC) by lane
//! milestone/909-item-3-composition-checks-the-approval. calef names crates. Considered
//! `installed_programs` (the table's grammar would carry the ELF parser under it, and every
//! consumer of the table would build one to ask a package a question), `approval_file` (the
//! owner's file's grammar is not a note's), and `moho_abi::capability_manifest_note` (the note's grammar
//! would carry the record's vocabulary, and every program build would link both).

#![no_std]

use installed_programs::{DirectoryRights, Granted};
use moho_abi::capability_manifest_note::OwnerGrants;

/// **Why a program's note could not be read**, as opposed to the program having none.
///
/// Name: provisional, minted 2026-11-01 (UTC) by lane
/// milestone/909-composer-reads-any-machines-note. calef names public items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnreadableNote {
    /// The bytes are not a little-endian ELF64 file, or a `PT_NOTE` in them is malformed.
    Elf(static_elf::Error),
    /// The program's manifest note is there, and its descriptor does not decode.
    Manifest(moho_abi::capability_manifest_note::Error),
    /// A zone the manifest asks for is not text.
    ZoneNotText,
}

/// **What one packaged program's note asks for, or why it cannot be read.** The asks are those of
/// [`asked_grants_of`], in its order. A program with no manifest note at all is `Ok` and asks for
/// nothing, which is the rule the spawn path applies; a program whose bytes or note are malformed
/// is an `Err`, so a caller that must not guess (the image composer) refuses and names it.
///
/// The note is found through the program headers alone ([`static_elf::NoteSegments`] and
/// [`static_elf::NoteSearch`]), which check no machine: a program built for another machine than the
/// reader's has the same note to read. Nothing here runs the program, which is why
/// [`static_elf::Elf::parse`]'s machine check does not belong to it.
///
/// Name: provisional, minted 2026-11-01 (UTC) by lane
/// milestone/909-composer-reads-any-machines-note. calef names public items.
pub fn checked_asked_grants_of<'b>(
    p: &package_archive::Program<'b>,
) -> Result<impl Iterator<Item = Granted<'b>> + use<'b>, UnreadableNote> {
    let bytes: &'b [u8] = p.bytes;
    let mut search = static_elf::NoteSearch::new(
        moho_abi::capability_manifest_note::OWNER,
        moho_abi::capability_manifest_note::MANIFEST,
    );
    let mut owner_search = static_elf::NoteSearch::new(
        moho_abi::capability_manifest_note::OWNER,
        moho_abi::capability_manifest_note::OWNER_GRANTS,
    );
    let mut note = None;
    let mut owner = None;
    for seg in static_elf::NoteSegments::from_head(bytes).map_err(UnreadableNote::Elf)? {
        let range = seg.range(bytes.len()).map_err(UnreadableNote::Elf)?;
        if let Some(d) = search
            .segment(&bytes[range.clone()], seg.alignment())
            .map_err(UnreadableNote::Elf)?
        {
            note = Some(d);
        }
        if let Some(d) = owner_search
            .segment(&bytes[range], seg.alignment())
            .map_err(UnreadableNote::Elf)?
        {
            owner = Some(d);
        }
    }
    let decoded = match note {
        None => None,
        Some(d) => Some(decoded_of_note(d)?),
    };
    let owner = match owner {
        None => OwnerGrants::NONE,
        Some(d) => moho_abi::capability_manifest_note::decode_owner_grants(d)
            .map_err(UnreadableNote::Manifest)?,
    };
    Ok(grants_of_decoded(decoded).chain(owner_grants_of(owner)))
}

/// A note's descriptor, decoded: the network ask, the zones and the service ask. The one decoding
/// half that [`checked_asked_grants_of`] and [`checked_asked_grants_of_note`] share, so the two
/// cannot disagree about what a descriptor holds.
fn decoded_of_note(
    descriptor: &[u8],
) -> Result<(bool, moho_abi::capability_manifest_note::Zones<'_>, bool), UnreadableNote> {
    let network = moho_abi::capability_manifest_note::decode(descriptor)
        .map_err(UnreadableNote::Manifest)?
        .network;
    let zones =
        moho_abi::capability_manifest_note::zones(descriptor).map_err(UnreadableNote::Manifest)?;
    let service = moho_abi::capability_manifest_note::asks_service(descriptor)
        .map_err(UnreadableNote::Manifest)?;
    if zones.iter().any(|z| core::str::from_utf8(z).is_err()) {
        return Err(UnreadableNote::ZoneNotText);
    }
    Ok((network, zones, service))
}

/// **What a manifest note's descriptor asks for**, or why it cannot be read: the network, then the
/// service ask, then each resolver zone, in the record's order. It is the decoding half of
/// [`checked_asked_grants_of`], for a caller that already holds the descriptor and not the whole
/// program (the delegated rollback reads a stored program's note a page at a time, and has no
/// `Program` to hand over).
///
/// Refuses a descriptor that does not decode ([`UnreadableNote::Manifest`]). A zone that is not
/// UTF-8 is refused there first, as `BadField`, because `decode` accepts canonical zones only; the
/// [`UnreadableNote::ZoneNotText`] check after it cannot fire today and stays as a second line of
/// defense.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane
/// lane/table-writes-no-grant-lines. calef names public items.
pub fn checked_asked_grants_of_note(
    descriptor: &[u8],
) -> Result<impl Iterator<Item = Granted<'_>> + use<'_>, UnreadableNote> {
    Ok(grants_of_decoded(Some(decoded_of_note(descriptor)?)))
}

/// **What an [`OWNER_GRANTS`](moho_abi::capability_manifest_note::OWNER_GRANTS) descriptor asks for**, or
/// why it cannot be read: the reboot object, sync, the installer, the catalog, the index store,
/// the activation directory and console input, each present only when its flag or right is set,
/// in the manifest's field order. It is the second half of a program's asks, beside
/// [`checked_asked_grants_of_note`].
///
/// Name: provisional, minted 2026-12-17 (UTC) by lane/4830-vouched-asks. calef names public items.
pub fn checked_asked_grants_of_owner_grants(
    descriptor: &[u8],
) -> Result<impl Iterator<Item = Granted<'static>>, UnreadableNote> {
    let grants = moho_abi::capability_manifest_note::decode_owner_grants(descriptor)
        .map_err(UnreadableNote::Manifest)?;
    Ok(owner_grants_of::<'static>(grants))
}

/// The asks an [`OwnerGrants`] carries, in the manifest's field order. Shared by both readers, so
/// they cannot disagree about what the note says.
fn owner_grants_of<'a>(grants: OwnerGrants) -> impl Iterator<Item = Granted<'a>> + use<'a> {
    let index_store = if grants.index_store_is_forbidden() {
        None
    } else if grants.index_store_is_writable() {
        Some(Granted::IndexStore(DirectoryRights::RW))
    } else {
        Some(Granted::IndexStore(DirectoryRights::R))
    };
    grants
        .reboot
        .then_some(Granted::Reboot)
        .into_iter()
        .chain(grants.sync.then_some(Granted::Sync))
        .chain(grants.installer.then_some(Granted::Installer))
        .chain(grants.catalog.then_some(Granted::Catalog))
        .chain(index_store)
        .chain(
            grants
                .activation_directory
                .then_some(Granted::ActivationDirectory),
        )
        .chain(grants.console_input.then_some(Granted::ConsoleInput))
}

/// The grants a decoded note asks for, in the record's order. Shared by the spawn-path reading and
/// the checked one, so the two cannot disagree about what a note says.
fn grants_of_decoded<'b>(
    decoded: Option<(bool, moho_abi::capability_manifest_note::Zones<'b>, bool)>,
) -> impl Iterator<Item = Granted<'b>> + use<'b> {
    let network = decoded
        .is_some_and(|(n, _, _)| n)
        .then_some(Granted::Network);
    let service = decoded
        .is_some_and(|(_, _, s)| s)
        .then_some(Granted::Service);
    let zones = decoded.into_iter().flat_map(move |(_, zones, _)| {
        zones
            .iter()
            .filter_map(|z| Some(Granted::Zone(core::str::from_utf8(z).ok()?)))
    });
    network.into_iter().chain(service).chain(zones)
}

/// **What one packaged program's note asks for**, as the grants the owner's yes covers: the
/// network, if it asks, then the service ask, then each resolver zone, keyed on nothing. The
/// order is the record's (directories first, then the installer, the network, the service, the
/// zones), which is the order a check and a confirmation walk.
///
/// Nothing for a program whose note cannot be read ([`checked_asked_grants_of`] says why); a
/// caller that must tell that from "asks for nothing" calls that. It reads only a program built
/// for the machine this code is compiled for; [`checked_asked_grants_of`] reads one built for any
/// machine.
///
/// Name: provisional, minted 2026-10-29 (UTC) by lane
/// milestone/909-item-3-composition-checks-the-approval. calef names public items.
pub fn asked_grants_of<'b>(
    p: &package_archive::Program<'b>,
) -> impl Iterator<Item = Granted<'b>> + use<'b> {
    let parsed = static_elf::Elf::parse(p.bytes).ok();
    let note = parsed.as_ref().and_then(|elf| {
        elf.note(
            moho_abi::capability_manifest_note::OWNER,
            moho_abi::capability_manifest_note::MANIFEST,
        )
        .ok()
        .flatten()
    });
    let owner = parsed
        .as_ref()
        .and_then(|elf| {
            elf.note(
                moho_abi::capability_manifest_note::OWNER,
                moho_abi::capability_manifest_note::OWNER_GRANTS,
            )
            .ok()
            .flatten()
        })
        .and_then(|d| moho_abi::capability_manifest_note::decode_owner_grants(d).ok())
        .unwrap_or(OwnerGrants::NONE);
    grants_of_decoded(note.and_then(|d| {
        Some((
            moho_abi::capability_manifest_note::decode(d).ok()?.network,
            moho_abi::capability_manifest_note::zones(d).ok()?,
            moho_abi::capability_manifest_note::asks_service(d).ok()?,
        ))
    }))
    .chain(owner_grants_of(owner))
}

#[cfg(test)]
mod tests;
