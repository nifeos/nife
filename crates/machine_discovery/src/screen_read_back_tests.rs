//! Host tests of [`super`], over a screen whose pages can be lost or aliased.
//!
//! Name: provisional, minted 2026-12-03 (UTC) by lane/screen-readback-clip.

extern crate std;

use std::vec;
use std::vec::Vec;

use super::{Verdict, Why, probe, samples, verdict_from_samples, word};
use crate::framebuffer::{Framebuffer, PixelOrder};

/// The screen the probe was written for: 3840x2160 with a lost tail at 31 MiB.
const FOUR_K: Framebuffer = screen(3840, 2160);

const fn screen(width: u32, height: u32) -> Framebuffer {
    Framebuffer {
        base: 0xd000_0000,
        width,
        height,
        stride: width * 4,
        order: PixelOrder::Bgrx,
    }
}

/// A screen's memory, with each page mapped to a page of storage, or to nothing. A page of storage
/// is its first word, the only one a probe of a page-aligned screen may touch: whole pages take
/// Miri over an hour.
struct Memory {
    pages: Vec<Option<usize>>,
    words: Vec<u32>,
}

impl Memory {
    fn new(found: &Framebuffer, page: impl Fn(usize) -> Option<usize>) -> Self {
        let count = found.span().expect("a span").div_ceil(4096);
        Self {
            pages: (0..count).map(page).collect(),
            words: vec![0x0000_00ff; count],
        }
    }

    fn at(&self, offset: usize) -> Option<usize> {
        assert_eq!(offset % 4096, 0, "a sample off its page's first word");
        self.pages[offset / 4096]
    }

    fn verdict(mut self, found: Framebuffer) -> Verdict {
        probe(
            found,
            &mut self,
            |m, at, word| {
                if let Some(i) = m.at(at) {
                    m.words[i] = word;
                }
            },
            || {},
            |m, at| m.at(at).map_or(0, |i| m.words[i]),
            |_| true,
        )
    }
}

/// The lost tail starts 1024 bytes into row 2116, so that row goes too.
#[test]
fn a_lost_tail_keeps_the_whole_rows_before_it() {
    let lost = 31 << 20;
    let verdict = Memory::new(&FOUR_K, |p| (p * 4096 < lost).then_some(p)).verdict(FOUR_K);
    let usable = verdict.usable(FOUR_K);
    assert!(matches!(verdict, Verdict::TailLost { first_lost, .. } if first_lost == lost));
    assert_eq!(
        usable,
        Framebuffer {
            height: 2116,
            ..FOUR_K
        }
    );
    assert_eq!(usable.span().expect("a span").div_ceil(4096), 7935);
}

#[test]
fn a_screen_that_reads_back_is_whole() {
    for found in [FOUR_K, screen(800, 600), screen(1024, 1), screen(4096, 1)] {
        assert_eq!(Memory::new(&found, Some).verdict(found), Verdict::Whole);
    }
}

/// Absent memory reads all zeros or all ones, or keeps what it held; none of them is a word the
/// probe writes.
#[test]
fn a_dead_screen_clips_nothing() {
    for value in [0, u32::MAX, 0x00ff_ffff] {
        let verdict = probe(
            FOUR_K,
            &mut (),
            |(), _, _| {},
            || {},
            |(), _| value,
            |_| true,
        );
        assert!(
            matches!(verdict, Verdict::KeptAll { failed, samples, why: Why::FirstPage }
                if failed == samples && samples == 8100)
        );
        assert_eq!(verdict.usable(FOUR_K), FOUR_K);
    }
}

/// A lost first page is not a lost tail, whatever comes after it.
#[test]
fn a_lost_first_page_clips_nothing() {
    let verdict = Memory::new(&FOUR_K, |p| (p != 0).then_some(p)).verdict(FOUR_K);
    assert!(matches!(
        verdict,
        Verdict::KeptAll {
            failed: 1,
            why: Why::FirstPage,
            ..
        }
    ));
}

/// Clipping at the first failure would lose rows that work; so would clipping at the last.
#[test]
fn a_failure_with_a_good_page_after_it_clips_nothing() {
    let last = FOUR_K.span().expect("a span").div_ceil(4096) - 1;
    for lost in [vec![5000], vec![5000, 6000, last], vec![last - 1]] {
        let verdict = Memory::new(&FOUR_K, |p| (!lost.contains(&p)).then_some(p)).verdict(FOUR_K);
        assert!(
            matches!(verdict, Verdict::KeptAll { failed, why: Why::Scattered, .. }
                if failed == lost.len()),
            "{lost:?}: {verdict:?}"
        );
        assert_eq!(verdict.usable(FOUR_K), FOUR_K);
    }
}

/// A tail that is the head again would paint over the head, and each of its words reads back if it
/// is checked before the head's is written.
#[test]
fn a_tail_that_aliases_the_head_is_lost() {
    let verdict = Memory::new(&FOUR_K, |p| Some(p % 7500)).verdict(FOUR_K);
    assert!(matches!(verdict, Verdict::TailLost { first_lost, .. } if first_lost == 7500 * 4096));
}

/// Two pages sharing storage inside the screen are one failure with good pages after it.
#[test]
fn two_pages_that_alias_clip_nothing() {
    let verdict = Memory::new(&FOUR_K, |p| Some(if p == 4000 { 3000 } else { p })).verdict(FOUR_K);
    assert!(matches!(
        verdict,
        Verdict::KeptAll {
            failed: 1,
            why: Why::Scattered,
            ..
        }
    ));
}

/// Never to zero rows (a one-row screen's second page is not a whole row either), and never below
/// what the caller can use.
#[test]
fn a_screen_is_not_clipped_to_nothing() {
    let samples = || [(0, true), (4096, true), (8192, false)].into_iter();
    let short = |found, least| verdict_from_samples(found, samples(), |s| s.height >= least);
    let kept_all = Verdict::KeptAll {
        failed: 1,
        samples: 3,
        why: Why::TooShort,
    };
    assert_eq!(short(screen(4096, 1), 0), kept_all);
    assert_eq!(short(screen(512, 5), 5), kept_all);
    assert!(
        matches!(short(screen(512, 5), 4), Verdict::TailLost { screen, .. } if screen.height == 4)
    );
}

/// Samples stay on page boundaries of memory, not of the screen, and inside the span.
#[test]
fn the_samples_follow_the_pages_of_memory() {
    let at = |base, span| samples(base, span).map(|(_, at)| at).collect::<Vec<_>>();
    assert_eq!(at(0x1000, 8192), [0, 4096]);
    assert_eq!(at(0x1ffe, 8192), [2, 4098]);
    assert_eq!(at(0x1800, 8192), [0, 2048, 6144]);
}

/// A word that ends one byte past the span is not sampled, on either kind of page.
#[test]
fn every_sample_ends_inside_the_span() {
    let at = |base, span| samples(base, span).map(|(_, at)| at).collect::<Vec<_>>();
    for (base, span, last) in [
        (0x1000, 4, 0),
        (0x1000, 4100, 4096),
        (0x1800, 4, 0),
        (0x1800, 2052, 2048),
        (0x1801, 7, 3),
        (0x1801, 2051, 2047),
    ] {
        assert_eq!(at(base, span).last(), Some(&last), "{base:#x} {span}");
        assert!(!at(base, span - 1).contains(&last), "{base:#x} {span}");
    }
}

/// The screen the probe was written for has one sample at the start of each of its 8100 pages.
#[test]
fn a_four_k_screen_is_sampled_at_every_page() {
    let span = FOUR_K.span().expect("a span");
    assert!(samples(FOUR_K.base, span).eq((0..8100).map(|i| (i, i * 4096))));
}

/// Each page's word is its own, up to a million pages, and neither all zeros nor all ones.
#[test]
fn a_word_is_the_page_number_under_two_fixed_bits() {
    let words = [0, 1, 0x1234, 0xf_ffff, 0x10_0000].map(word);
    assert_eq!(
        words,
        [0x50_0000, 0x50_0001, 0x50_1234, 0x5f_ffff, 0x50_0000]
    );
}

/// A boot line prints these, and a reader of one has nothing else to tell the cases apart.
#[test]
fn each_reason_names_its_own_cause() {
    assert_eq!(Why::FirstPage.text(), "the first page fails");
    assert_eq!(Why::Scattered.text(), "the failures are not one tail");
    assert_eq!(Why::TooShort.text(), "the rows left are too few");
}
