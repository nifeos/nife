//! The online-cpu set as pure logic: **which cpus a hart mask names, and the k-th of them.**
//!
//! The kernel's set of online cpus is a bitmask (`smp::ONLINE_MASK`), and the bug class this crate
//! exists to kill is treating that set as `0..count`. On QEMU `virt` the set is contiguous from
//! zero; on the VisionFive 2 it is `{1, 2, 3}` (slot 0 is the S7, an M-mode monitor core with no
//! MMU), where count-as-index touches a parked core's per-CPU state and skips an online cpu. The
//! kernel's `smp::online_cpus` and `smp::nth_online` delegate here and add only the live mask, so
//! the shape QEMU cannot boot is proven on the host. See `nifeos/record:notes/visionfive2/hart-roster-stops.md`.
//!
//! # EXAMPLES
//!
//! The VisionFive 2's shape, the one QEMU cannot represent:
//!
//! ```
//! let vf2 = 0b1110usize; // harts {1, 2, 3} online, slot 0 parked
//! assert_eq!(cpu_set::cpus_in(vf2).collect::<Vec<_>>(), vec![1, 2, 3]);
//! assert_eq!(cpu_set::nth_in(vf2, 0), Some(1)); // the 0th online cpu is 1, not 0
//! assert_eq!(cpu_set::nth_in(vf2, 3), Some(1)); // wraps around the set
//! ```
//!
//! Name: ratified 2026-08-14 (calef, the same day the first-silicon online-set sweep introduced
//! it). A noun for the thing it holds, a set of cpus, and the POSIX term for exactly this concept
//! (`cpu_set_t`, `sched_setaffinity`), which puts it in the naming tenet's protected class: a name
//! the reader already knows from outside costs them nothing. `cpus` alone was rejected as a
//! generic word, and `hart_mask` as RISC-V vocabulary for a crate both ISAs use.
#![cfg_attr(not(test), no_std)]

/// Iterator over the set bit positions of a mask, ascending. See [`cpus_in`].
#[derive(Clone, Copy)]
pub struct Cpus(usize);

impl Iterator for Cpus {
    type Item = usize;

    #[inline]
    fn next(&mut self) -> Option<usize> {
        if self.0 == 0 {
            return None;
        }
        let i = self.0.trailing_zeros() as usize;
        self.0 &= self.0 - 1; // clear the lowest set bit
        Some(i)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let n = self.0.count_ones() as usize;
        (n, Some(n))
    }
}

impl ExactSizeIterator for Cpus {}

/// The cpus a mask names, by id, in ascending order. This is the only correct way to enumerate
/// per-cpu state for "every online cpu": a range `0..count` is the same loop only when the set is
/// contiguous from zero, which is a property of QEMU `virt` and not of machines.
#[inline]
pub fn cpus_in(mask: usize) -> Cpus {
    Cpus(mask)
}

/// The k-th cpu the mask names, wrapping around the set; `None` only for an empty mask. The
/// sampler's safe form of "a random cpu from the set": `nth_in(mask, rng())` never lands outside
/// the mask, where `rng() % count` as an *index* lands on parked cpus and skips online ones.
#[inline]
pub fn nth_in(mask: usize, k: usize) -> Option<usize> {
    let n = mask.count_ones() as usize;
    if n == 0 {
        return None;
    }
    cpus_in(mask).nth(k % n)
}

/// **A set of cpus by id, as wide as the caller sizes it**: `WORDS` 64-bit words, so ids
/// `0..64 * WORDS`. A caller sizes it from its own id bound (`bound.div_ceil(64)`), so it covers
/// every id that bound allows, where a single `u64` or `usize` mask stops at 64 and a shift by 64
/// or more panics or wraps to the wrong cpu.
///
/// ```
/// let mut set = cpu_set::CpuSet::<16>::new(); // ids 0..1024
/// assert!(set.insert(3));
/// assert!(set.insert(1023));
/// assert!(!set.insert(3), "already there");
/// assert!(set.contains(1023) && !set.contains(64));
/// let mut cpus = set.iter();
/// assert_eq!((cpus.next(), cpus.next(), cpus.next()), (Some(3), Some(1023), None));
/// ```
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/timer-expiry-linear, after POSIX
/// `cpu_set_t`, as the crate is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CpuSet<const WORDS: usize> {
    words: [u64; WORDS],
}

impl<const WORDS: usize> Default for CpuSet<WORDS> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const WORDS: usize> CpuSet<WORDS> {
    /// One past the highest id the set can hold.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/timer-expiry-linear.
    pub const CAPACITY: usize = 64 * WORDS;

    /// The empty set.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/timer-expiry-linear.
    pub const fn new() -> Self {
        CpuSet { words: [0; WORDS] }
    }

    /// Add `cpu`; `true` if it was not already in the set, as `HashSet::insert` answers. Panics if
    /// `cpu` is not below [`Self::CAPACITY`], since a set sized from the caller's bound holding an
    /// id past it is the caller's bug, and dropping it would lose a cpu silently.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/timer-expiry-linear.
    pub fn insert(&mut self, cpu: usize) -> bool {
        let (word, bit) = (cpu / 64, 1u64 << (cpu % 64));
        let fresh = self.words[word] & bit == 0;
        self.words[word] |= bit;
        fresh
    }

    /// Whether `cpu` is in the set; `false` for an id past [`Self::CAPACITY`].
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/timer-expiry-linear.
    pub fn contains(&self, cpu: usize) -> bool {
        self.words
            .get(cpu / 64)
            .is_some_and(|w| w & (1u64 << (cpu % 64)) != 0)
    }

    /// The cpus in the set, by id, ascending.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/timer-expiry-linear.
    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.words.iter().enumerate().flat_map(|(i, &w)| {
            let mut rest = w;
            core::iter::from_fn(move || {
                if rest == 0 {
                    return None;
                }
                let bit = rest.trailing_zeros() as usize;
                rest &= rest - 1; // clear the lowest set bit
                Some(64 * i + bit)
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The VisionFive 2's online set, the shape that found the bug: harts {1, 2, 3}, slot 0 parked.
    const VF2: usize = 0b1110;

    #[test]
    fn the_visionfive2_mask_yields_exactly_its_harts_in_order() {
        assert_eq!(cpus_in(VF2).collect::<Vec<_>>(), vec![1, 2, 3]);
    }

    #[test]
    fn count_as_index_is_not_this_iterator() {
        // The disease, stated as arithmetic: the count-3 range and the 3-cpu set share a length
        // and not a single element beyond {1, 2}. Index 0 is a parked core; cpu 3 is skipped.
        let range: Vec<usize> = (0..cpus_in(VF2).len()).collect();
        assert_eq!(range, vec![0, 1, 2]);
        assert!(
            cpus_in(VF2).all(|c| c != 0),
            "the set never names parked slot 0"
        );
        assert!(
            range.iter().all(|&c| c != 3),
            "the range never reaches online cpu 3"
        );
    }

    #[test]
    fn nth_wraps_around_the_set_and_never_leaves_it() {
        for k in 0..32 {
            let c = nth_in(VF2, k).expect("non-empty mask");
            assert!(VF2 & (1 << c) != 0, "nth_in({k}) = {c} is not in the mask");
            assert_eq!(c, [1, 2, 3][k % 3], "wrap order");
        }
    }

    #[test]
    fn a_contiguous_mask_agrees_with_the_range_it_replaced() {
        // On QEMU virt the old idiom was right by coincidence; the new one must be identical there,
        // or the sweep changed behavior on the machine every merge boots.
        for n in 1..=8usize {
            let mask = (1 << n) - 1;
            assert_eq!(
                cpus_in(mask).collect::<Vec<_>>(),
                (0..n).collect::<Vec<_>>()
            );
            for k in 0..2 * n {
                assert_eq!(nth_in(mask, k), Some(k % n));
            }
        }
    }

    #[test]
    fn the_empty_mask_is_empty_and_says_so() {
        assert_eq!(cpus_in(0).count(), 0);
        assert_eq!(nth_in(0, 0), None);
        assert_eq!(nth_in(0, 7), None);
    }

    #[test]
    fn every_mask_up_to_a_byte_yields_its_own_bits() {
        // Exhaustive over 8-bit masks, which since the 2026-08-14 bump is exactly MAXIMUM_CPUS: the
        // iterator yields exactly the set bits, ascending, and its length is the popcount.
        for mask in 0usize..256 {
            let got: Vec<usize> = cpus_in(mask).collect();
            let want: Vec<usize> = (0..8).filter(|i| mask & (1 << i) != 0).collect();
            assert_eq!(got, want, "mask {mask:#b}");
            assert_eq!(cpus_in(mask).len(), mask.count_ones() as usize);
        }
    }

    /// The set's members, read with `iter` but never more of them than the set can hold, so an
    /// `iter` that fails to end fails an assertion here rather than hanging the run.
    fn members<const WORDS: usize>(set: &CpuSet<WORDS>) -> Vec<usize> {
        set.iter().take(CpuSet::<WORDS>::CAPACITY + 1).collect()
    }

    /// Ids at and past 64, where a `u64` mask's shift panics or wraps: each lands in its own word,
    /// up to the 1,024-id ceiling, and none aliases a low id.
    #[test]
    fn a_cpu_set_holds_ids_past_64_up_to_the_ceiling() {
        let mut set = CpuSet::<16>::new();
        assert_eq!(CpuSet::<16>::CAPACITY, 1024);
        for cpu in [0, 63, 64, 65, 127, 128, 1023] {
            assert!(set.insert(cpu), "{cpu} was not in the set");
        }
        assert!(!set.insert(64));
        assert_eq!(members(&set), vec![0, 63, 64, 65, 127, 128, 1023]);
        for cpu in [1, 62, 66, 129, 1022, 1024, 1 << 20] {
            assert!(!set.contains(cpu), "{cpu} aliases a member");
        }
    }

    #[test]
    #[should_panic]
    fn a_cpu_set_refuses_an_id_past_its_capacity() {
        CpuSet::<1>::new().insert(64);
    }

    /// The one-word set agrees with the `usize` mask it replaces wherever the mask was right.
    #[test]
    fn a_one_word_cpu_set_agrees_with_the_mask_below_64() {
        for mask in 0usize..256 {
            let mut set = CpuSet::<1>::new();
            for c in cpus_in(mask) {
                set.insert(c);
            }
            assert_eq!(members(&set), cpus_in(mask).collect::<Vec<_>>());
        }
    }
}
