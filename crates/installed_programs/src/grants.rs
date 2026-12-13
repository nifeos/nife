//! **What a manifest asks and an approval file allows**: [`Granted`], [`DirectoryRights`] and the
//! comparison [`covers`] and [`extras`] make (milestone 892 (a std program at the prompt holds the
//! network and a resolver)). A generation records no grants: installing or vouching grants the
//! whole manifest (decision 339, F1 A of 2026-12-13). The table reader accepts a line that begins
//! `grant ` and skips it unchecked, so an older generation, which did record them, reads clean and
//! a rollback across the change works. Split from the crate root under §266 (a Rust source file
//! stays under 2,000 lines).
//!
//! Name: provisional, minted 2026-10-19 (UTC) by milestone/892-installed-programs-hold-the-network-and-zones.

/// **What an install or a vouch grants, and what an approval file allows**: one ask of a manifest
/// note, or one allowance of an approval file.
///
/// Name: provisional, minted 2026-10-19 (UTC) by milestone/892-installed-programs-hold-the-network-and-zones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Granted<'a> {
    /// The network: a client view of the stack, connecting out.
    Network,
    /// Names in one resolver zone, as dotted text; `""` is the root zone, written `.` in the line.
    Zone(&'a str),
    /// **Runs as a service, now and at every boot** (milestone 910 (a package declares a
    /// service)'s grant, recorded here since milestone 911 (scripted installs grant only what the
    /// owner's approval file allows)). Nothing starts a recorded service until 910 builds the
    /// start; the record and the subset test are this milestone's.
    ///
    ///
    /// Name: provisional, minted 2026-10-28 (UTC) by milestone/911-scripted-installs-approval-file.
    Service,
    /// **A directory the package may hold, with its rights** (milestone 911). The name is one
    /// word a row can spell; the rights are [`DirectoryRights`]. No manifest asks for one yet (the ask
    /// rides milestone 910's declaration), so the host tests are the only readers.
    ///
    ///
    /// Name: provisional, minted 2026-10-28 (UTC) by milestone/911-scripted-installs-approval-file.
    Directory(&'a str, DirectoryRights),
    /// **The installer endpoint, within the approval that allows it** (milestone 911's delegation).
    /// A manifest asks for it by the approval's name; the record carries the ask without the name,
    /// because a package may hold the endpoint within one approval only and the approval that
    /// answered is the row generation's `answered` line.
    ///
    ///
    /// Name: provisional, minted 2026-10-28 (UTC) by milestone/911-scripted-installs-approval-file.
    Installer,
}

/// **The rights a [`Granted::Directory`] grant carries**, as the approval file spells
/// them: `r` reads and walks, `rw` writes too. A `r` ask lies within a `rw` allowance, and
/// not the other way.
///
/// Name: provisional, minted 2026-10-28 (UTC) by milestone/911-scripted-installs-approval-file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectoryRights {
    /// Read, list and walk (`moho_abi::file_system::directory`'s `ENUMERATE | READ | DESCEND`).
    R,
    /// And write.
    RW,
}

impl DirectoryRights {
    /// The rights the spelling names, or `None` for anything else.
    ///
    ///
    /// Name: provisional, minted 2026-10-28 (UTC) by milestone/911-scripted-installs-approval-file.
    pub fn parse(spelling: &str) -> Option<Self> {
        match spelling {
            "r" => Some(DirectoryRights::R),
            "rw" => Some(DirectoryRights::RW),
            _ => None,
        }
    }

    /// The spelling, as the approval file writes it.
    ///
    ///
    /// Name: provisional, minted 2026-10-28 (UTC) by milestone/911-scripted-installs-approval-file.
    pub fn spell(self) -> &'static str {
        match self {
            DirectoryRights::R => "r",
            DirectoryRights::RW => "rw",
        }
    }

    /// Whether this set's every right is in `allowance`'s.
    ///
    ///
    /// Name: provisional, minted 2026-10-28 (UTC) by milestone/911-scripted-installs-approval-file.
    pub fn is_within(self, allowance: DirectoryRights) -> bool {
        match (self, allowance) {
            (DirectoryRights::R, _) => true,
            (DirectoryRights::RW, DirectoryRights::RW) => true,
            (DirectoryRights::RW, DirectoryRights::R) => false,
        }
    }
}

/// The spelling of the root zone where an empty word cannot be written, as an approval file spells it.
///
/// Name: provisional, minted 2026-10-19 (UTC) by milestone/892-installed-programs-hold-the-network-and-zones.
pub const ROOT_ZONE: &str = ".";

/// **Whether one grant set covers another ask** (milestone 911 (scripted installs grant only
/// what the owner's approval file allows)): the ask is one of the allowed grants. A zone is
/// covered by the same zone and no other (the root zone is spelled, never implied); a directory
/// by the same name and rights that hold its own ([`DirectoryRights::within`]); the network, the
/// service and the installer each by themselves. The digest is not compared: an approval file's
/// entry bounds a package, and the asks of every program it carries are checked against the one
/// entry.
pub(super) fn covered(allowed: &[Granted<'_>], ask: &Granted<'_>) -> bool {
    allowed.iter().any(|a| covers(*a, *ask))
}

/// Whether one [`Granted`] covers another, digests apart: the comparison the subset test and the
/// approval file's check share.
///
/// Name: provisional, minted 2026-10-28 (UTC) by milestone/911-scripted-installs-approval-file.
pub fn covers(allowed: Granted<'_>, ask: Granted<'_>) -> bool {
    match (allowed, ask) {
        (Granted::Network, Granted::Network)
        | (Granted::Service, Granted::Service)
        | (Granted::Installer, Granted::Installer) => true,
        (Granted::Zone(a), Granted::Zone(b)) => a == b,
        (Granted::Directory(an, ar), Granted::Directory(bn, br)) => an == bn && br.is_within(ar),
        _ => false,
    }
}

/// **Every ask `allowed` does not cover**, in `asks`' order: what a subset test names, one extra
/// grant at a time. It never grants the intersection: the caller refuses whole when this yields
/// anything, and names what it yields.
///
/// ```
/// use installed_programs::{covers, Granted};
/// assert!(covers(Granted::Network, Granted::Network));
/// assert!(!covers(Granted::Zone("nife.test"), Granted::Zone("example.net")));
/// ```
///
/// Name: provisional, minted 2026-10-28 (UTC) by milestone/911-scripted-installs-approval-file.
pub fn extras<'g, 'a>(
    allowed: &'a [Granted<'a>],
    asks: &'g [Granted<'g>],
) -> impl Iterator<Item = &'g Granted<'g>> {
    asks.iter().filter(move |ask| !covered(allowed, ask))
}
