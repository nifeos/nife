//! **The grant table**: which badge may resolve which zone, and in which window its page lives.
//! A module of its own so the crate root stays an index.
//!
//! Name: provisional, milestone 892's lane (#2011), 2026-10-12 (UTC), for the module and the file.
//! The pull request records no other name considered.

use domain_name_stub_resolver::Name;

use crate::{
    MAXIMUM_GRANTS, MAXIMUM_NAME_FIELD_BYTES, OPERATION_FORGET, OPERATION_GRANT, Outcome,
    control_fields, refusal, status,
};

/// Why [`Grants::check`] refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denied {
    /// No grant was ever completed for this badge.
    NoGrant,
    /// The badge has a grant, and the name is not within its zone.
    OutsideZone,
}

/// What a control message did, for the resolver to ignore and a test to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    /// A piece of a grant was taken; more are due.
    Partial,
    /// The last piece arrived and the zone parsed: the badge's grant is in force in this window.
    Granted(usize),
    /// Refused, and the badge's grant (if this was a re-grant) is gone rather than half-written.
    Refused(Refusal),
    /// The badge's grant is withdrawn and this window is free: the resolver gives up whatever page
    /// is mapped there before another badge can be granted it.
    Forgotten(usize),
}

/// Why a control message was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Not an operation the spawner has.
    UnknownOperation,
    /// Badge 0 is the spawner's own capability, so it cannot be granted anything.
    BadgeZero,
    /// A piece arrived out of order, or a continuation for a grant nobody started.
    OutOfOrder,
    /// The zone is longer than a name can be.
    TooLong,
    /// The zone's text is not a name `Name::from_dotted` accepts.
    BadZone,
    /// Every window already belongs to another badge.
    Full,
    /// A forget for a badge that holds no window.
    NoSuchGrant,
}

impl Control {
    /// **The reply to a control `CALL`** that did this: [`status::OK`], or
    /// [`status::BAD_REQUEST`] with the [`Refusal`]'s code in the detail byte ([`refusal`]).
    ///
    /// Name: provisional.
    pub const fn reply(self) -> Outcome {
        match self {
            Control::Refused(why) => Outcome {
                status: status::BAD_REQUEST,
                detail: why.code(),
                count: 0,
            },
            Control::Partial | Control::Granted(_) | Control::Forgotten(_) => {
                Outcome::of(status::OK)
            }
        }
    }
}

impl Refusal {
    /// **This refusal's number on the wire**, one of [`refusal`].
    ///
    /// Name: provisional.
    pub const fn code(self) -> u8 {
        match self {
            Refusal::UnknownOperation => refusal::UNKNOWN_OPERATION,
            Refusal::BadgeZero => refusal::BADGE_ZERO,
            Refusal::OutOfOrder => refusal::OUT_OF_ORDER,
            Refusal::TooLong => refusal::TOO_LONG,
            Refusal::BadZone => refusal::BAD_ZONE,
            Refusal::Full => refusal::FULL,
            Refusal::NoSuchGrant => refusal::NO_SUCH_GRANT,
        }
    }

    /// **The refusal a number on the wire names**, or `None` for a number [`refusal`] does not
    /// have.
    ///
    /// Name: provisional.
    pub const fn from_code(code: u8) -> Option<Refusal> {
        Some(match code {
            refusal::UNKNOWN_OPERATION => Refusal::UnknownOperation,
            refusal::BADGE_ZERO => Refusal::BadgeZero,
            refusal::OUT_OF_ORDER => Refusal::OutOfOrder,
            refusal::TOO_LONG => Refusal::TooLong,
            refusal::BAD_ZONE => Refusal::BadZone,
            refusal::FULL => Refusal::Full,
            refusal::NO_SUCH_GRANT => Refusal::NoSuchGrant,
            _ => return None,
        })
    }
}

/// **What the resolver answered a control `CALL`**, from the reply's first word: `Ok` when the
/// message was accepted, `Err(Some(why))` when it was refused, and `Err(None)` for a word that is
/// no control reply (a `CALL` the kernel failed, or a status or detail the contract does not
/// have). A spawner treats both errors alike: the badge holds no grant.
///
/// Name: provisional.
pub const fn control_answer(word: u64) -> Result<(), Option<Refusal>> {
    match Outcome::from_word(word) {
        Some(Outcome {
            status: status::OK,
            detail: 0,
            count: 0,
        }) => Ok(()),
        Some(Outcome {
            status: status::BAD_REQUEST,
            detail,
            count: 0,
        }) => Err(Refusal::from_code(detail)),
        _ => Err(None),
    }
}

#[derive(Clone, Copy)]
struct Entry {
    /// 0 for a free entry: no client's badge is 0.
    badge: u32,
    /// In force only when `complete`.
    zone: Name,
    complete: bool,
    /// The zone's text so far, while the spawner's messages arrive.
    text: [u8; MAXIMUM_NAME_FIELD_BYTES],
    text_bytes_received: u8,
    text_bytes_total: u8,
}

impl Entry {
    const FREE: Entry = Entry {
        badge: 0,
        zone: Name::root(),
        complete: false,
        text: [0; MAXIMUM_NAME_FIELD_BYTES],
        text_bytes_received: 0,
        text_bytes_total: 0,
    };
}

/// The badge, the zone as dotted text (as `Name` prints it), whether it is in force, and how much
/// of a grant in progress has arrived. The text buffer itself is left out: its bytes past the
/// count are stale.
impl core::fmt::Debug for Entry {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Entry")
            .field("badge", &self.badge)
            .field("zone", &self.zone)
            .field("complete", &self.complete)
            .field("text_bytes_received", &self.text_bytes_received)
            .field("text_bytes_total", &self.text_bytes_total)
            .finish()
    }
}

/// **Which badge may resolve which zone**, and which window its page lives in.
///
/// An entry's index is its client's window, fixed for the resolver's life (see the crate's BUGS),
/// so the resolver maps a client's page at the same place every time and a re-grant does not move
/// it. Every `usize` the table hands back ([`Control::Granted`], [`Control::Forgotten`],
/// [`Grants::check`], [`Grants::granted`]) is that window, below [`MAXIMUM_GRANTS`].
///
/// # Examples
///
/// A spawner grants badge 7 the zone `example.test`:
///
/// ```
/// use domain_name_stub_resolver::Name;
/// use domain_name_resolution_contract::{Denied, Grants, grant_messages};
///
/// let mut grants = Grants::new();
/// for (first_word, second_word) in grant_messages(7, b"example.test").unwrap() {
///     grants.control(first_word, second_word);
/// }
/// let asked = Name::from_dotted("packages.example.test").unwrap();
/// assert!(grants.check(7, &asked).is_ok());
/// let elsewhere = Name::from_dotted("evilexample.test").unwrap();
/// assert_eq!(grants.check(7, &elsewhere), Err(Denied::OutsideZone));
/// assert_eq!(grants.check(8, &asked), Err(Denied::NoGrant));
/// ```
#[derive(Debug)]
pub struct Grants {
    entries: [Entry; MAXIMUM_GRANTS],
}

impl Default for Grants {
    fn default() -> Self {
        Self::new()
    }
}

impl Grants {
    /// No grants: every badge is denied.
    pub const fn new() -> Grants {
        Grants {
            entries: [Entry::FREE; MAXIMUM_GRANTS],
        }
    }

    /// **Take one control message from the spawner.** The caller has already established that it
    /// arrived with badge 0; this reads only the words.
    pub fn control(&mut self, first_word: u64, second_word: u64) -> Control {
        let (operation, offset, total, badge) = control_fields(first_word);
        if operation == OPERATION_FORGET {
            return self.forget(badge);
        }
        if operation != OPERATION_GRANT {
            return Control::Refused(Refusal::UnknownOperation);
        }
        if badge == 0 {
            return Control::Refused(Refusal::BadgeZero);
        }
        if total as usize > MAXIMUM_NAME_FIELD_BYTES {
            return self.refuse(badge, Refusal::TooLong);
        }
        let at = match self.position(badge) {
            Some(at) => at,
            None if offset == 0 => match self.entries.iter().position(|e| e.badge == 0) {
                Some(free) => free,
                None => return Control::Refused(Refusal::Full),
            },
            None => return Control::Refused(Refusal::OutOfOrder),
        };
        let e = &mut self.entries[at];
        if offset == 0 {
            // A fresh grant, or a re-grant: the old zone stops applying now, not when the new one
            // completes, so there is never a moment where a half-sent zone is in force.
            e.badge = badge;
            e.complete = false;
            e.text_bytes_received = 0;
            e.text_bytes_total = total;
        } else if e.complete || offset != e.text_bytes_received || total != e.text_bytes_total {
            return self.refuse(badge, Refusal::OutOfOrder);
        }
        // An entry's bytes received never pass its total: a fresh grant starts at 0, a later piece
        // is taken only at exactly the count received so far, and a piece adds at most what is
        // still due. So the subtraction never wraps, and `start + n` is at most the total, which
        // the length check above holds to the buffer's size. The Kani harness in `verification`
        // checks it.
        let bytes = second_word.to_le_bytes();
        let n = (e.text_bytes_total - e.text_bytes_received).min(8) as usize;
        let start = e.text_bytes_received as usize;
        // A byte at a time rather than `copy_from_slice`: Kani models a copy of a length it does
        // not know as one copy into the whole table, and that ran past the proof's memory fence
        // even for a single message, where this loop proves in under a minute.
        for (i, &byte) in bytes[..n].iter().enumerate() {
            e.text[start + i] = byte;
        }
        e.text_bytes_received += n as u8;
        if e.text_bytes_received < e.text_bytes_total {
            return Control::Partial;
        }
        let zone = core::str::from_utf8(&e.text[..e.text_bytes_received as usize])
            .ok()
            .and_then(|text| Name::from_dotted(text).ok());
        match zone {
            Some(zone) => {
                e.zone = zone;
                e.complete = true;
                Control::Granted(at)
            }
            None => self.refuse(badge, Refusal::BadZone),
        }
    }

    /// **May `badge` ask about `name`?** The window its page is in, or why not.
    pub fn check(&self, badge: u32, name: &Name) -> Result<usize, Denied> {
        let at = self.granted(badge).ok_or(Denied::NoGrant)?;
        if name.is_within(&self.entries[at].zone) {
            Ok(at)
        } else {
            Err(Denied::OutsideZone)
        }
    }

    /// The window of `badge`'s grant, if one is in force. Where its page goes when it attaches one.
    pub fn granted(&self, badge: u32) -> Option<usize> {
        self.position(badge).filter(|&at| self.entries[at].complete)
    }

    fn position(&self, badge: u32) -> Option<usize> {
        if badge == 0 {
            return None;
        }
        self.entries.iter().position(|e| e.badge == badge)
    }

    /// Withdraw `badge`'s grant, complete or half-sent, and free its window.
    fn forget(&mut self, badge: u32) -> Control {
        if badge == 0 {
            return Control::Refused(Refusal::BadgeZero);
        }
        match self.position(badge) {
            Some(at) => {
                self.entries[at] = Entry::FREE;
                Control::Forgotten(at)
            }
            None => Control::Refused(Refusal::NoSuchGrant),
        }
    }

    /// A refused grant leaves nothing behind: the badge keeps its window (it is still the badge's,
    /// see the BUGS), and has no zone.
    fn refuse(&mut self, badge: u32, why: Refusal) -> Control {
        if let Some(at) = self.position(badge) {
            let e = &mut self.entries[at];
            e.complete = false;
            e.text_bytes_received = 0;
            e.text_bytes_total = 0;
        }
        Control::Refused(why)
    }
}
