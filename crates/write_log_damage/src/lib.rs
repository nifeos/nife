//! **The damage a dying machine or a lying device does to a disk, applied to a recorded write
//! log**. Milestone 37 (RedoxFS crash consistency) made it for RedoxFS, and milestone 997 (ext4
//! through rsext4 under the crash injector) applies it to ext4.
//!
//! A workload runs once against a recording device, whose ordered log of block writes and flushes
//! is exactly what the platter was asked to do. Each crash is then the pristine image plus a prefix,
//! a mutilation or a reordering of that log. For a device that persists writes in issue order that
//! is the crash itself, not an approximation, and every fault point starts from a byte-identical
//! image. The recording device and the mount that judges the result belong to the filesystem under
//! test; this crate holds only the part that knows nothing about any filesystem.

//! # Reordering, and what a flush promises
//!
//! A device with a volatile write cache may persist the writes it acknowledged in any order until
//! the next flush, which returns only once every earlier write is on the platter. So a cut inside
//! the interval between two flushes leaves every write before the interval whole and some subset of
//! the interval's writes. [`sampled_order`] draws one order a device could have used, and
//! [`reordered_image`] cuts after a prefix of it. Two writes to one block keep their issue order in
//! every sampled order: a later write to a block a device has acknowledged replaces the earlier one
//! in its cache, and no device persists the older bytes over the newer.

//! # BUGS
//!
//! - The block is fixed at [`BLOCK`] bytes. A recording device that sees writes of several blocks
//!   splits them into one [`Write`] per block, which is what lets a cut or a reorder separate them.
//! - The reordering is sampled, not exhaustive: an interval of `n` writes has up to `n!` orders, and
//!   a caller states how many it draws.
//!
//! Name: provisional, minted 2026-11-28 (UTC) by milestone/997-ext4-crash-sweeps, when the model
//! left `redoxfs_server::crash` so an oracle could link it without RedoxFS. calef names crates.

#![no_std]

extern crate alloc;

use alloc::vec::Vec;
use core::ops::Range;

/// The size of one recorded block write, in bytes.
///
/// Name: provisional, minted by milestone 37 (RedoxFS crash consistency) in
/// `redoxfs_server::crash`, moved here 2026-11-28 (UTC) by milestone/997-ext4-crash-sweeps.
pub const BLOCK: usize = 4096;

/// One block write, as the device saw it: which block, and the [`BLOCK`] bytes offered for it.
///
/// Name: provisional, minted by milestone 37 (RedoxFS crash consistency) in
/// `redoxfs_server::crash`, moved here 2026-11-28 (UTC) by milestone/997-ext4-crash-sweeps.
pub struct Write {
    /// The block written, in units of [`BLOCK`] bytes from the start of the device.
    pub block: u64,
    /// The bytes the device was given for it.
    pub data: [u8; BLOCK],
}

/// What went wrong at the device. Every variant is stated in terms of **what reached the platter**,
/// because that is the only thing a filesystem can reason about; whether the write returned success
/// to the caller is a separate question, and it is what makes [`Damage::Dropped`] interesting.
///
/// Name: provisional, minted by milestone 37 (RedoxFS crash consistency) in
/// `redoxfs_server::crash`, moved here 2026-11-28 (UTC) by milestone/997-ext4-crash-sweeps.
#[derive(Clone, Copy, Debug)]
pub enum Damage {
    /// A power cut. Writes `1..=landed` reached the platter; nothing after did, and the process is
    /// gone with them.
    Cut {
        /// How many writes landed.
        landed: usize,
    },
    /// A power cut that caught a write in flight: writes `1..landed` are whole, write `landed`
    /// landed only its first `bytes` bytes, and the rest of that block still holds the old
    /// contents. Nothing after landed.
    TornCut {
        /// The write the cut caught, numbered from 1.
        landed: usize,
        /// How many of its leading bytes landed.
        bytes: usize,
    },
    /// A device that **acknowledged write `index` and never persisted it**, then carried on
    /// persisting everything after. A volatile write cache that lost one block, or a disk that
    /// lies about ordering.
    Dropped {
        /// The write that never landed, numbered from 1.
        index: usize,
    },
    /// The same lie with a half-written block: write `index` persisted only its first `bytes`
    /// bytes, and every write after it landed whole.
    Torn {
        /// The write that landed torn, numbered from 1.
        index: usize,
        /// How many of its leading bytes landed.
        bytes: usize,
    },
}

fn apply(image: &mut [u8], write: &Write, bytes: usize) {
    let offset = write.block as usize * BLOCK;
    image[offset..offset + bytes].copy_from_slice(&write.data[..bytes]);
}

/// Rebuild the image the platter would hold after `damage`, from the pristine image and the log.
///
/// Writes are numbered from 1 in issue order, matching how a person counts them when reading a
/// trace. The pristine image is never modified.
///
/// Name: provisional, minted by milestone 37 (RedoxFS crash consistency) in
/// `redoxfs_server::crash`, moved here 2026-11-28 (UTC) by milestone/997-ext4-crash-sweeps.
pub fn damaged_image(pristine: &[u8], log: &[Write], damage: Damage) -> Vec<u8> {
    let mut image = pristine.to_vec();
    match damage {
        Damage::Cut { landed } => {
            for write in &log[..landed] {
                apply(&mut image, write, BLOCK);
            }
        }
        Damage::TornCut { landed, bytes } => {
            for write in &log[..landed - 1] {
                apply(&mut image, write, BLOCK);
            }
            apply(&mut image, &log[landed - 1], bytes);
        }
        Damage::Dropped { index } => {
            for (i, write) in log.iter().enumerate() {
                if i + 1 != index {
                    apply(&mut image, write, BLOCK);
                }
            }
        }
        Damage::Torn { index, bytes } => {
            for (i, write) in log.iter().enumerate() {
                apply(
                    &mut image,
                    write,
                    if i + 1 == index { bytes } else { BLOCK },
                );
            }
        }
    }
    image
}

/// The intervals between flushes, as ranges of 0-based indices into a log of `writes` writes.
///
/// `flushes` holds, for each flush the device saw, how many writes it had seen before it, in
/// order. An interval holds the writes between two flushes; one with no writes is left out, and the
/// writes after the last flush form the last interval.
///
/// Name: provisional, minted 2026-11-28 (UTC) by milestone/997-ext4-crash-sweeps.
pub fn intervals(writes: usize, flushes: &[usize]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    for &end in flushes.iter().chain(core::iter::once(&writes)) {
        if end > start {
            out.push(start..end);
            start = end;
        }
    }
    out
}

/// One order in which a device could have persisted the writes of `interval`, drawn from `seed`:
/// a permutation of the interval's indices in which the writes to any one block keep their issue
/// order. The same seed draws the same order.
///
/// Name: provisional, minted 2026-11-28 (UTC) by milestone/997-ext4-crash-sweeps.
pub fn sampled_order(log: &[Write], interval: Range<usize>, seed: u64) -> Vec<usize> {
    let mut order: Vec<usize> = interval.collect();
    // A Fisher-Yates shuffle driven by xorshift64, so the crate needs no random-number dependency.
    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    for i in (1..order.len()).rev() {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        order.swap(i, (state % (i as u64 + 1)) as usize);
    }
    // Put each block's writes back in issue order, in the slots the shuffle gave that block.
    let mut slots: Vec<(u64, usize)> = order
        .iter()
        .enumerate()
        .map(|(slot, &index)| (log[index].block, slot))
        .collect();
    slots.sort_unstable();
    let mut by_block: Vec<(u64, usize)> = order.iter().map(|&i| (log[i].block, i)).collect();
    by_block.sort_unstable();
    for ((_, slot), (_, index)) in slots.into_iter().zip(by_block) {
        order[slot] = index;
    }
    order
}

/// Rebuild the image the platter would hold after a cut inside a reordered interval: every write
/// before `order`'s interval whole, then the first `landed` writes of `order`, and nothing after.
///
/// `order` is a permutation of one interval's indices, as [`sampled_order`] draws one.
///
/// Name: provisional, minted 2026-11-28 (UTC) by milestone/997-ext4-crash-sweeps.
pub fn reordered_image(pristine: &[u8], log: &[Write], order: &[usize], landed: usize) -> Vec<u8> {
    let start = order.iter().copied().min().unwrap_or(0);
    let mut image = pristine.to_vec();
    for write in &log[..start] {
        apply(&mut image, write, BLOCK);
    }
    for &index in &order[..landed] {
        apply(&mut image, &log[index], BLOCK);
    }
    image
}

#[cfg(test)]
mod tests {
    extern crate std;

    use alloc::vec;

    use super::*;

    fn write(block: u64, byte: u8) -> Write {
        Write {
            block,
            data: [byte; BLOCK],
        }
    }

    fn blocks(image: &[u8]) -> Vec<u8> {
        image.chunks(BLOCK).map(|b| b[0]).collect()
    }

    #[test]
    fn each_damage_lands_what_it_says() {
        let pristine = vec![0u8; 3 * BLOCK];
        let log = [write(0, 1), write(1, 2), write(2, 3)];
        let at = |damage| blocks(&damaged_image(&pristine, &log, damage));
        assert_eq!(at(Damage::Cut { landed: 2 }), [1, 2, 0]);
        assert_eq!(at(Damage::Dropped { index: 2 }), [1, 0, 3]);
        let torn = damaged_image(
            &pristine,
            &log,
            Damage::TornCut {
                landed: 2,
                bytes: 8,
            },
        );
        assert_eq!(
            (torn[BLOCK + 7], torn[BLOCK + 8], torn[2 * BLOCK]),
            (2, 0, 0)
        );
        let lied = damaged_image(&pristine, &log, Damage::Torn { index: 1, bytes: 8 });
        assert_eq!((lied[7], lied[8], lied[2 * BLOCK]), (1, 0, 3));
    }

    #[test]
    fn intervals_split_at_each_flush_and_skip_empty_ones() {
        assert_eq!(intervals(5, &[2, 2, 5]), vec![0..2, 2..5]);
        assert_eq!(intervals(5, &[]), vec![0..5]);
        assert_eq!(intervals(4, &[1]), vec![0..1, 1..4]);
    }

    #[test]
    fn a_sampled_order_is_a_permutation_keeping_each_block_in_issue_order() {
        let log = [
            write(0, 1),
            write(7, 2),
            write(3, 3),
            write(7, 4),
            write(5, 5),
            write(3, 6),
            write(7, 7),
        ];
        let mut moved = false;
        for seed in 0..64 {
            let order = sampled_order(&log, 1..7, seed);
            let mut sorted = order.clone();
            sorted.sort_unstable();
            assert_eq!(sorted, (1..7).collect::<Vec<_>>());
            for block in [3, 7] {
                let issued: Vec<usize> = order
                    .iter()
                    .copied()
                    .filter(|&i| log[i].block == block)
                    .collect();
                assert!(
                    issued.windows(2).all(|w| w[0] < w[1]),
                    "seed {seed}: {order:?}"
                );
            }
            assert_eq!(order, sampled_order(&log, 1..7, seed));
            moved |= order != (1..7).collect::<Vec<_>>();
        }
        assert!(moved, "no seed reordered anything");
    }

    /// The crash sweeps' expected output depends on the exact orders a seed draws, so a change to
    /// the generator shows here first rather than as a changed count.
    #[test]
    fn a_seed_always_draws_the_same_order() {
        let log: Vec<Write> = (0..8).map(|b| write(b, 0)).collect();
        assert_eq!(sampled_order(&log, 0..8, 1), [2, 1, 3, 6, 7, 0, 4, 5]);
        assert_eq!(sampled_order(&log, 0..8, 2), [4, 7, 5, 1, 0, 6, 2, 3]);
    }

    #[test]
    fn a_reordered_cut_lands_the_interval_prefix_on_top_of_everything_before_it() {
        let pristine = vec![0u8; 4 * BLOCK];
        let log = [write(0, 1), write(1, 2), write(2, 3), write(3, 4)];
        let image = reordered_image(&pristine, &log, &[3, 1, 2], 1);
        assert_eq!(blocks(&image), [1, 0, 0, 4]);
        let whole = reordered_image(&pristine, &log, &[3, 1, 2], 3);
        assert_eq!(
            blocks(&whole),
            blocks(&damaged_image(&pristine, &log, Damage::Cut { landed: 4 }))
        );
    }
}
