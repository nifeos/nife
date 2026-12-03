//! **Whether a screen keeps what is written to it, and how much of it to use.** Firmware can
//! describe a screen whose last pages are not memory anybody can write: on xenon the linear map of
//! a 3840x2160 screen runs into memory the graphics controller keeps for itself, so writes past
//! row 2116 are dropped and read back as 0. [`probe`] writes one word to each page, reads them
//! back, and answers with a [`Verdict`]; [`verdict_from_samples`] is the decision alone, from the samples.
//!
//! Name: provisional minted 2026-12-03 (UTC) by lane/screen-readback-clip.
//!
//! # BUGS
//!
//! - One word per 4 KiB page: a page that keeps its first word and drops others reads as good.
//! - A read answered by a cache proves nothing. The kernel probes through its boot map, which is
//!   uncached on a machine whose firmware typed the screen uncached or write-combining (xenon's is
//!   uncached); a screen behind a write-back range always passes.
//! - A screen whose reads do not work at all fails at its first page, so nothing is clipped.

use crate::framebuffer::Framebuffer;

/// The distance between samples, and the alignment of every sample but the first.
const PAGE: usize = 4096;

/// The bits of a pixel compared: the fourth byte of both pixel orders is unused, so hardware may
/// not keep it.
const COLOR_BITS: u32 = 0x00ff_ffff;

/// What a screen's readback says to use of it.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/screen-readback-clip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Every sample read back.
    Whole,
    /// Every sample from byte `first_lost` to the end failed and every one before it passed: use
    /// `screen`, the same screen with only the whole rows that end at or before that byte.
    TailLost {
        /// The screen to use.
        screen: Framebuffer,
        /// The byte offset of the first failed sample.
        first_lost: usize,
    },
    /// Samples failed in some other shape, so no height is known to be right: use all of it.
    KeptAll {
        /// How many samples failed.
        failed: usize,
        /// How many samples there were.
        samples: usize,
        /// Why no tail was cut off.
        why: Why,
    },
}

/// Why [`Verdict::KeptAll`] clipped nothing.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/screen-readback-clip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The first page failed, so reads or writes may not work at all.
    FirstPage,
    /// A failed page is followed by a good one, so the failures are not a lost tail.
    Scattered,
    /// The rows left are too few to use.
    TooShort,
}

impl Why {
    /// The reason as a boot line says it.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by lane/screen-readback-clip.
    #[must_use]
    pub const fn text(self) -> &'static str {
        match self {
            Self::FirstPage => "the first page fails",
            Self::Scattered => "the failures are not one tail",
            Self::TooShort => "the rows left are too few",
        }
    }
}

impl Verdict {
    /// The part of `found` to use.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by lane/screen-readback-clip.
    #[must_use]
    pub const fn usable(&self, found: Framebuffer) -> Framebuffer {
        match self {
            Self::TailLost { screen, .. } => *screen,
            Self::Whole | Self::KeptAll { .. } => found,
        }
    }
}

/// Each sample's number and byte offset: the first aligned pixel, then the start of every later
/// page of memory, as long as the word there ends inside `span`.
///
/// The offsets come from a range, so a screen has no more samples than pages and the probe ends.
fn samples(base: u64, span: usize) -> impl DoubleEndedIterator<Item = (usize, usize)> {
    // Only the address's low bits are read, so the cast loses nothing on a 32-bit host.
    let start = base as usize;
    let lead = start.wrapping_neg() % 4;
    let into_page = start.wrapping_add(lead) % PAGE;
    let end = span
        .checked_sub(lead + 4)
        .map_or(0, |last| into_page + last + 1);
    (0..end)
        .step_by(PAGE)
        .map(move |from_page| lead + from_page.saturating_sub(into_page))
        .enumerate()
}

/// The word sample `index` holds: unique to the page, so a page that is another page in disguise
/// is caught, and never all zeros or all ones, which is what absent memory reads as.
const fn word(index: usize) -> u32 {
    0x0050_0000 | (index as u32 & 0x000f_ffff)
}

/// **Decide how much of `found` to use** from its samples in ascending order: each one's byte
/// offset, and whether it read back. `holds` answers whether a screen is tall enough to be worth
/// using; a tail is not cut off below that, or to no rows at all.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/screen-readback-clip.
#[must_use]
pub fn verdict_from_samples(
    found: Framebuffer,
    samples: impl Iterator<Item = (usize, bool)>,
    holds: impl FnOnce(Framebuffer) -> bool,
) -> Verdict {
    let mut count = 0;
    let mut failed = 0;
    let mut first_lost = None;
    let mut scattered = false;
    for (at, good) in samples {
        count += 1;
        if good {
            scattered |= first_lost.is_some();
        } else {
            failed += 1;
            first_lost = first_lost.or(Some((count, at)));
        }
    }
    let Some((nth, first_lost)) = first_lost else {
        return Verdict::Whole;
    };
    let kept_all = |why| Verdict::KeptAll {
        failed,
        samples: count,
        why,
    };
    if nth == 1 {
        return kept_all(Why::FirstPage);
    }
    if scattered {
        return kept_all(Why::Scattered);
    }
    let screen = Framebuffer {
        height: u32::try_from(first_lost / found.stride as usize).unwrap_or(found.height),
        ..found
    };
    if screen.height == 0 || !holds(screen) {
        return kept_all(Why::TooShort);
    }
    Verdict::TailLost { screen, first_lost }
}

/// **Write one word to each page of `found`, read them all back, and [`verdict_from_samples`]**. `write` and
/// `read` take a byte offset of an aligned four-byte word inside the screen's span; `settle` runs
/// between the two passes and must make the writes reach the screen. What the samples held is lost.
///
/// Every write comes before any read, and the writes go from the end to the start, so a tail that
/// is really the head under a second address holds the head's words and fails.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/screen-readback-clip.
#[must_use]
pub fn probe<S>(
    found: Framebuffer,
    screen: &mut S,
    mut write: impl FnMut(&mut S, usize, u32),
    settle: impl FnOnce(),
    mut read: impl FnMut(&mut S, usize) -> u32,
    holds: impl FnOnce(Framebuffer) -> bool,
) -> Verdict {
    let Some(span) = found.span() else {
        return Verdict::Whole;
    };
    for (index, at) in samples(found.base, span).rev() {
        write(screen, at, word(index));
    }
    settle();
    verdict_from_samples(
        found,
        samples(found.base, span)
            .map(|(index, at)| (at, read(screen, at) & COLOR_BITS == word(index))),
        holds,
    )
}

#[cfg(test)]
#[path = "screen_read_back_tests.rs"]
mod tests;
