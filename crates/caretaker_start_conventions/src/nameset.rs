//! Name: provisional, minted 2026-12-07 (UTC) by lane/1164-file-system-from-moho-abi.

use super::grant;

/// **The most names one set grant carries**, where `ARG_MAX` becomes a capability limit.
///
/// Measured, not chosen: at sixteen names a program planning one grant ran off its stack, because
/// a set travels by value through four frames a debug build does not collapse. Exceeding it is a
/// refusal before anything runs, never a truncation: a program that grants `rm *.txt` can show the
/// set first, and a grant that quietly took a prefix would be one nobody checked.
///
/// Name: provisional, minted 2026-12-07 (UTC) by lane/1164-file-system-from-moho-abi.
pub const MAXIMUM_NAMES: usize = 8;

/// **The most bytes of name one set carries, all its names together.** A second bound beside
/// [`MAXIMUM_NAMES`], for the same stack: a set travels by value through the planner's frames, so
/// what it costs is its bytes, and holding eight names of [`grant::MAXIMUM_NAME_BYTES`] each would
/// cost eight times what a set of ordinary names needs. Two of the longest names fit, or eight of
/// 64 bytes. Over it is the same
/// refusal as a ninth name, never a truncation.
///
/// Name: provisional, minted 2026-12-07 (UTC) by lane/1164-file-system-from-moho-abi.
pub const MAXIMUM_NAME_SET_BYTES: usize = 512;

/// Bytes an encoded set occupies at most: a two-byte header per name, the names, and the
/// terminator.
///
/// Name: provisional, minted 2026-12-07 (UTC) by lane/1164-file-system-from-moho-abi.
pub const MAXIMUM_BYTES: usize = 2 * MAXIMUM_NAMES + MAXIMUM_NAME_SET_BYTES + 1;

// A set arrives in one page, and the longest name has to fit in one set.
const _: () = assert!(MAXIMUM_BYTES <= moho_abi::file_system::PAGE_BYTES);
const _: () = assert!(MAXIMUM_NAME_SET_BYTES >= 2 * grant::MAXIMUM_NAME_BYTES);

/// Bit 0 of a record's flags byte: this name was a directory when the grant was planned.
///
/// Name: provisional, minted 2026-12-07 (UTC) by lane/1164-file-system-from-moho-abi.
pub const IS_DIRECTORY: u8 = 1 << 0;

/// Write `names` into `out`, returning the bytes used, or `None` if the set does not fit, a name
/// is empty or too long, there are more than [`MAXIMUM_NAMES`] of them, or together they are over
/// [`MAXIMUM_NAME_SET_BYTES`].
///
/// A record is a length byte, a flags byte ([`IS_DIRECTORY`]), then the name; a zero length ends
/// the set, so a name may not be empty.
///
/// **`None` rather than a short write**, for [`MAXIMUM_NAMES`]'s reason: the caller is building a
/// capability, and a truncated capability is a different capability.
///
/// Name: provisional, minted 2026-12-07 (UTC) by lane/1164-file-system-from-moho-abi.
pub fn encode(names: &[(&[u8], bool)], out: &mut [u8]) -> Option<usize> {
    if names.len() > MAXIMUM_NAMES {
        return None;
    }
    let mut n = 0;
    let mut name_bytes = 0;
    for &(name, is_directory) in names {
        if !grant::fits(name) {
            return None;
        }
        name_bytes += name.len();
        if name_bytes > MAXIMUM_NAME_SET_BYTES {
            return None;
        }
        let end = n + 2 + name.len();
        if end + 1 > out.len() {
            return None;
        }
        out[n] = name.len() as u8;
        out[n + 1] = if is_directory { IS_DIRECTORY } else { 0 };
        out[n + 2..end].copy_from_slice(name);
        n = end;
    }
    *out.get_mut(n)? = 0;
    Some(n + 1)
}

/// Walk an encoded set: `(name, is_directory)` per record. Stops at the terminator, at the first
/// record that runs off the end, which is what a truncated buffer looks like and must not be
/// read as a name, at a record whose flags byte sets a bit other than [`IS_DIRECTORY`], and
/// after [`MAXIMUM_NAMES`] records. [`Names::damage_offset`] then tells the
/// last two stops from the terminator.
///
/// **The last stop is the contract, not a guess.** [`encode`] never writes more than
/// [`MAXIMUM_NAMES`] records, so a buffer holding more was not made by it. Reading only the first
/// [`MAXIMUM_NAMES`] of them can only make a set narrower, never wider. It also bounds every walk a
/// caretaker makes against a buffer it was handed.
///
/// # Examples
///
/// ```
/// use caretaker_start_conventions::nameset;
///
/// let mut set = [0u8; nameset::MAXIMUM_BYTES];
/// let used = nameset::encode(&[(b"a.txt", false), (b"drafts", true)], &mut set).unwrap();
///
/// let mut names = nameset::iter(&set[..used]);
/// assert_eq!(names.next(), Some((&b"a.txt"[..], false)));
/// assert_eq!(names.next(), Some((&b"drafts"[..], true)));
/// assert_eq!(names.next(), None);
/// assert_eq!(names.damage_offset(), None);
/// assert!(nameset::contains(&set[..used], b"drafts"));
///
/// // Without its terminator the set is damaged at the byte the terminator belonged in.
/// let mut cut = nameset::iter(&set[..used - 1]);
/// assert_eq!(cut.by_ref().count(), 2);
/// assert_eq!(cut.damage_offset(), Some(used - 1));
/// ```
///
/// Name: provisional, minted 2026-12-07 (UTC) by lane/1164-file-system-from-moho-abi.
pub fn iter(buffer: &[u8]) -> Names<'_> {
    Names {
        buffer,
        at: 0,
        read: 0,
        damage: None,
    }
}

/// Whether `name` is in the set. **This is the whole of the attenuation**: the caretaker asks
/// it once per name-taking request against its granted directory, and a name that is not in the
/// set is `ENOENT`, because in that scope there is no such name.
///
/// Name: provisional, minted 2026-12-07 (UTC) by lane/1164-file-system-from-moho-abi.
pub fn contains(buffer: &[u8], name: &[u8]) -> bool {
    iter(buffer).any(|(n, _)| n == name)
}

/// How many names the set holds.
///
/// Name: provisional, minted 2026-12-07 (UTC) by lane/1164-file-system-from-moho-abi.
pub fn count(buffer: &[u8]) -> usize {
    iter(buffer).count()
}

/// The iterator [`iter`] returns.
///
/// Name: provisional, minted 2026-12-07 (UTC) by lane/1164-file-system-from-moho-abi.
#[derive(Clone, Debug)]
pub struct Names<'a> {
    /// What is left to read, starting at the next record.
    buffer: &'a [u8],
    /// Bytes read so far, so a damaged record has an offset.
    at: usize,
    /// Records read so far, against [`MAXIMUM_NAMES`].
    read: usize,
    damage: Option<usize>,
}

impl Names<'_> {
    /// **Where the walk stopped short of the terminator**, in bytes from the start of the
    /// buffer: `Some` once [`Iterator::next`] has answered `None` at a record that runs off the
    /// end, at a missing terminator, at a flag [`encode`] never writes, or at a record past
    /// [`MAXIMUM_NAMES`]. `None` while the walk
    /// goes on or when it ended at the terminator.
    ///
    /// Name: provisional, minted 2026-12-07 (UTC) by lane/1164-file-system-from-moho-abi.
    pub const fn damage_offset(&self) -> Option<usize> {
        self.damage
    }
}

impl<'a> Iterator for Names<'a> {
    type Item = (&'a [u8], bool);

    fn next(&mut self) -> Option<Self::Item> {
        if self.buffer.first() == Some(&0) {
            return None;
        }
        let record = if self.read < MAXIMUM_NAMES {
            self.read_record()
        } else {
            None
        };
        let Some((name, is_directory, rest)) = record else {
            self.damage = Some(self.at);
            return None;
        };
        self.at += 2 + name.len();
        self.read += 1;
        self.buffer = rest;
        Some((name, is_directory))
    }
}

impl<'a> Names<'a> {
    /// The record at the front of what is left, or `None` when it runs off the end or sets a
    /// flag [`encode`] never writes.
    fn read_record(&self) -> Option<(&'a [u8], bool, &'a [u8])> {
        let (&len, rest) = self.buffer.split_first()?;
        let (&flags, rest) = rest.split_first()?;
        if flags & !IS_DIRECTORY != 0 {
            return None;
        }
        let (name, rest) = rest.split_at_checked(len as usize)?;
        Some((name, flags & IS_DIRECTORY != 0, rest))
    }
}

impl core::iter::FusedIterator for Names<'_> {}

#[cfg(test)]
mod tests;
