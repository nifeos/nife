//! **The ring's sizes and its accounting**: what `OPEN`'s sizes become after the driver adjusts
//! them, where a `WRITE`'s frames go, and how many of the frames played were the client's and how
//! many were silence.
//!
//! The ring is `blocks` blocks of `block_frames` frames, and the engine plays them in order,
//! looping. Frames are counted by absolute position from `START`, so a position's slot is its
//! remainder by the ring size. The engine is always inside one block, the block in flight; a
//! client's frames never go into it, only into the blocks after it, so what a block will play is
//! fixed the moment it enters flight. A frame of that block the client did not write is zero,
//! which the converter plays as silence, and counts as silence.
//!
//! The contract's numbers are parameters ([`Limits`]) rather than imports, so this module does
//! not depend on `moho_abi`; the driver passes `moho_abi::audio_output`'s constants.
//!
//! Name: provisional.

/// **What bounds a ring**: the contract's rules and the driver's own limits.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The shortest block, in milliseconds at the rate. The contract's
    /// `MINIMUM_BLOCK_MILLISECONDS`.
    pub minimum_block_milliseconds: u32,
    /// The fewest blocks in a ring. The contract's `MINIMUM_RING_BLOCKS`.
    pub minimum_ring_blocks: u32,
    /// The largest ring, in bytes. The contract's `MAXIMUM_RING_BYTES`.
    pub maximum_ring_bytes: u32,
    /// The largest block, in frames: the engine's
    /// [`MAXIMUM_BLOCK_ITEMS`](crate::direct_memory_access::MAXIMUM_BLOCK_ITEMS) for one frame an
    /// item.
    pub maximum_block_frames: u32,
    /// The most blocks in a ring: the descriptors the driver keeps room for.
    pub maximum_ring_blocks: u32,
}

/// The default block, 20 milliseconds, and ring, 160 milliseconds: OpenBSD `sndiod`'s defaults,
/// which the contract's example also uses.
///
/// Name: provisional.
pub const DEFAULT_BLOCK_MILLISECONDS: u32 = 20;
/// See [`DEFAULT_BLOCK_MILLISECONDS`].
///
/// Name: provisional.
pub const DEFAULT_RING_MILLISECONDS: u32 = 160;

/// The descriptors this driver keeps room for, which caps a ring at 64 blocks: one page of 64-byte
/// descriptors. The contract's 64 KiB ceiling allows more only for blocks under 1,024 bytes.
///
/// Name: provisional.
pub const MAXIMUM_RING_BLOCKS: u32 = 64;

/// **A ring's sizes, in frames**.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Geometry {
    /// The frames in one block.
    pub block_frames: u32,
    /// The blocks in the ring.
    pub blocks: u32,
}

impl Geometry {
    /// The frames in the ring.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn ring_frames(self) -> u32 {
        self.block_frames * self.blocks
    }
}

/// `numerator / denominator`, rounded to nearest, half up.
const fn nearest(numerator: u64, denominator: u64) -> u64 {
    (numerator + denominator / 2) / denominator
}

/// **The ring `OPEN` gets**: the sizes asked for, each 0 for the driver's default, adjusted to
/// `limits` at `rate_hertz` and `frame_bytes`. The block is set first: the one asked for, or 20
/// milliseconds, held between the shortest the contract allows and the largest that fits
/// `minimum_ring_blocks` times in the ring. Then the ring: the whole number of those blocks
/// nearest the size asked for, or nearest 160 milliseconds, held between `minimum_ring_blocks` and
/// the most that fit. `None` when no ring meets every limit, which the contract's own limits never
/// cause.
///
/// Name: provisional.
#[must_use]
pub const fn adjust(
    limits: &Limits,
    rate_hertz: u32,
    frame_bytes: u32,
    ring_frames: u32,
    block_frames: u32,
) -> Option<Geometry> {
    if frame_bytes == 0 || limits.minimum_ring_blocks == 0 {
        return None;
    }
    let rate = rate_hertz as u64;
    let minimum_blocks = limits.minimum_ring_blocks as u64;
    let shortest = (rate * limits.minimum_block_milliseconds as u64).div_ceil(1_000);
    let shortest = if shortest == 0 { 1 } else { shortest };
    let fitting = limits.maximum_ring_bytes as u64 / frame_bytes as u64 / minimum_blocks;
    let longest = if fitting < limits.maximum_block_frames as u64 {
        fitting
    } else {
        limits.maximum_block_frames as u64
    };
    if shortest > longest || (limits.maximum_ring_blocks as u64) < minimum_blocks {
        return None;
    }
    let asked = if block_frames == 0 {
        nearest(rate * DEFAULT_BLOCK_MILLISECONDS as u64, 1_000)
    } else {
        block_frames as u64
    };
    let block = if asked < shortest {
        shortest
    } else if asked > longest {
        longest
    } else {
        asked
    };
    let room = limits.maximum_ring_bytes as u64 / (block * frame_bytes as u64);
    let most = if room < limits.maximum_ring_blocks as u64 {
        room
    } else {
        limits.maximum_ring_blocks as u64
    };
    let asked_ring = if ring_frames == 0 {
        nearest(rate * DEFAULT_RING_MILLISECONDS as u64, 1_000)
    } else {
        ring_frames as u64
    };
    let blocks = nearest(asked_ring, block);
    let blocks = if blocks < minimum_blocks {
        minimum_blocks
    } else if blocks > most {
        most
    } else {
        blocks
    };
    Some(Geometry {
        block_frames: block as u32,
        blocks: blocks as u32,
    })
}

/// The largest count either counter reaches: the contract keeps both below 2^63.
///
/// Name: provisional.
pub const MAXIMUM_COUNT: u64 = (1 << 63) - 1;

/// **Where an accepted write's frames go**: `frames` frames, the first `first.1` of them at frame
/// slot `first.0` of the ring and the rest at slot 0. Slots count frames, not bytes.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    /// The frames accepted, which may be fewer than offered.
    pub frames: u32,
    /// The slot and length of the first run.
    pub first: (u32, u32),
    /// The length of the second run, which starts at slot 0; 0 when the write does not wrap.
    pub second: u32,
}

/// **Blocks the engine finished**: `count` blocks from block slot `first_slot`, wrapping. The
/// driver zeroes each and marks its descriptor valid again before the engine comes round.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Finished {
    /// The first finished block's slot.
    pub first_slot: u32,
    /// The blocks finished.
    pub count: u32,
}

/// **One open ring's accounting**.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ring {
    geometry: Geometry,
    running: bool,
    /// The position after the last frame a client wrote, or after the block in flight if that is
    /// later.
    written_end: u64,
    /// The first position of the block in flight; 0 while stopped.
    in_flight_start: u64,
    /// How many of the block in flight's frames are the client's.
    in_flight_written: u32,
    played_frames: u64,
    silence_frames: u64,
}

impl Ring {
    /// A stopped, empty ring of `geometry`.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn new(geometry: Geometry) -> Self {
        Self {
            geometry,
            running: false,
            written_end: 0,
            in_flight_start: 0,
            in_flight_written: 0,
            played_frames: 0,
            silence_frames: 0,
        }
    }

    /// The ring's sizes.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn geometry(&self) -> Geometry {
        self.geometry
    }

    /// Whether the engine runs.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn is_running(&self) -> bool {
        self.running
    }

    /// **The frames a write may fill now**: while stopped, what is left of the ring; while
    /// running, every slot not ahead of the client and not in the block in flight.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn free_frames(&self) -> u32 {
        let end = self.in_flight_start + self.geometry.ring_frames() as u64;
        if self.written_end >= end {
            0
        } else {
            (end - self.written_end) as u32
        }
    }

    /// **Accepts as many of `frames` as fit**, at most [`Ring::free_frames`], and says where they
    /// go. The driver copies them there. While stopped, the contract refuses a write past the free
    /// frames before calling this; while running, the driver holds the rest and offers it again
    /// after the next finished block.
    ///
    /// Name: provisional.
    pub const fn write(&mut self, frames: u32) -> Placement {
        let free = self.free_frames();
        let frames = if frames < free { frames } else { free };
        let ring = self.geometry.ring_frames();
        let slot = (self.written_end % ring as u64) as u32;
        let room = ring - slot;
        let first = if frames < room { frames } else { room };
        self.written_end += frames as u64;
        Placement {
            frames,
            first: (slot, first),
            second: frames - first,
        }
    }

    /// Makes the block at `start` the one in flight, fixing how much of it is the client's.
    const fn enter_flight(&mut self, start: u64) {
        let block = self.geometry.block_frames as u64;
        self.in_flight_start = start;
        self.in_flight_written = if self.written_end <= start {
            0
        } else if self.written_end - start >= block {
            block as u32
        } else {
            (self.written_end - start) as u32
        };
        if self.written_end < start + block {
            self.written_end = start + block;
        }
    }

    /// **`START`**: both counters to zero and block 0 in flight. The driver then starts the engine.
    ///
    /// Name: provisional.
    pub const fn start(&mut self) {
        self.played_frames = 0;
        self.silence_frames = 0;
        self.running = true;
        self.enter_flight(0);
    }

    /// The block slot in flight.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn in_flight_slot(&self) -> u32 {
        ((self.in_flight_start / self.geometry.block_frames as u64) % self.geometry.blocks as u64)
            as u32
    }

    /// **The engine is now in block slot `engine_slot`**: every block from the one in flight up
    /// to it has finished. Each counts its client frames as played and the rest as silence. The
    /// driver calls this at each poll, with the slot the channel's source address gives
    /// (`LoopingChain::block_in_flight`). A slot equal
    /// to the one in flight means no block finished; an engine that lapped the whole ring between
    /// two calls is not seen (see the crate's BUGS).
    ///
    /// Name: provisional.
    pub const fn engine_at(&mut self, engine_slot: u32) -> Finished {
        let blocks = self.geometry.blocks;
        let first_slot = self.in_flight_slot();
        if !self.running || engine_slot >= blocks {
            return Finished {
                first_slot,
                count: 0,
            };
        }
        let count = (engine_slot + blocks - first_slot) % blocks;
        let block = self.geometry.block_frames;
        let mut done = 0;
        while done < count {
            let written = self.in_flight_written as u64;
            self.played_frames = saturate(self.played_frames + written);
            self.silence_frames = saturate(self.silence_frames + (block as u64 - written));
            self.enter_flight(self.in_flight_start + block as u64);
            done += 1;
        }
        Finished { first_slot, count }
    }

    /// **`STOP`, once the block in flight has finished**: the engine halted, the ring emptied. The
    /// driver zeroes every slot. The counters keep their values until the next `START`.
    ///
    /// Name: provisional.
    pub const fn stop(&mut self) {
        self.running = false;
        self.written_end = 0;
        self.in_flight_start = 0;
        self.in_flight_written = 0;
    }

    /// **`POSITION`**: the client's frames played and the silence played, each counted when its
    /// block finishes. Their sum is every frame played since `START`.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn position(&self) -> (u64, u64) {
        (self.played_frames, self.silence_frames)
    }
}

/// `count`, held at [`MAXIMUM_COUNT`].
const fn saturate(count: u64) -> u64 {
    if count > MAXIMUM_COUNT {
        MAXIMUM_COUNT
    } else {
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `moho_abi::audio_output`'s numbers at `nifeos/moho_abi@bd9cbc2d72e4`, and this driver's.
    const LIMITS: Limits = Limits {
        minimum_block_milliseconds: 1,
        minimum_ring_blocks: 2,
        maximum_ring_bytes: 65_536,
        maximum_block_frames: 65_536,
        maximum_ring_blocks: MAXIMUM_RING_BLOCKS,
    };
    const RATE: u32 = 48_340;
    const FRAME: u32 = 4;

    /// The contract's `Opened::new` rules, restated: what the driver adjusts to must pass them.
    fn contract_accepts(rate: u32, frame_bytes: u32, geometry: Geometry) -> bool {
        let block = u64::from(geometry.block_frames);
        let ring = u64::from(geometry.ring_frames());
        block * 1_000 >= u64::from(rate)
            && ring >= block * 2
            && ring % block == 0
            && ring * u64::from(frame_bytes) <= 65_536
    }

    #[test]
    fn defaults_are_twenty_and_one_hundred_sixty_milliseconds() {
        let geometry = adjust(&LIMITS, RATE, FRAME, 0, 0).unwrap();
        assert_eq!(geometry.block_frames, 967);
        assert_eq!(geometry.blocks, 8);
        let at_48_000 = adjust(&LIMITS, 48_000, FRAME, 0, 0).unwrap();
        assert_eq!(
            (at_48_000.block_frames, at_48_000.ring_frames()),
            (960, 7_680)
        );
    }

    #[test]
    fn asked_sizes_are_kept_when_they_fit() {
        let geometry = adjust(&LIMITS, 48_000, FRAME, 7_680, 960).unwrap();
        assert_eq!(
            geometry,
            Geometry {
                block_frames: 960,
                blocks: 8
            }
        );
    }

    #[test]
    fn sizes_are_held_to_the_limits() {
        // A block under a millisecond grows to one.
        assert_eq!(
            adjust(&LIMITS, RATE, FRAME, 0, 10).unwrap().block_frames,
            49
        );
        // The shortest block is the rate times the minimum milliseconds, rounded up.
        let five_milliseconds = Limits {
            minimum_block_milliseconds: 5,
            ..LIMITS
        };
        assert_eq!(
            adjust(&five_milliseconds, 48_000, FRAME, 0, 10)
                .unwrap()
                .block_frames,
            240
        );
        // A block too large for two in 64 KiB shrinks to half of it.
        assert_eq!(
            adjust(&LIMITS, RATE, FRAME, 0, 60_000)
                .unwrap()
                .block_frames,
            8_192
        );
        // A ring of one block grows to two.
        assert_eq!(adjust(&LIMITS, RATE, FRAME, 900, 960).unwrap().blocks, 2);
        // A ring past 64 KiB shrinks to fit.
        let big = adjust(&LIMITS, RATE, FRAME, 1_000_000, 960).unwrap();
        assert_eq!(big.blocks, 17);
        // Small blocks stop at the descriptor budget.
        assert_eq!(adjust(&LIMITS, RATE, FRAME, 16_000, 49).unwrap().blocks, 64);
        // A ring between whole blocks goes to the nearest.
        assert_eq!(
            adjust(&LIMITS, RATE, FRAME, 2_500, 1_000).unwrap().blocks,
            3
        );
        assert_eq!(
            adjust(&LIMITS, RATE, FRAME, 2_400, 1_000).unwrap().blocks,
            2
        );
    }

    #[test]
    fn impossible_limits_give_none() {
        let tight = Limits {
            maximum_ring_bytes: 100,
            ..LIMITS
        };
        assert_eq!(adjust(&tight, RATE, FRAME, 0, 0), None);
        let no_descriptors = Limits {
            maximum_ring_blocks: 1,
            ..LIMITS
        };
        assert_eq!(adjust(&no_descriptors, RATE, FRAME, 0, 0), None);
        // The edges themselves are possible: the shortest block is the longest, and the fewest
        // blocks are the most.
        let one_size = Limits {
            maximum_block_frames: 49,
            ..LIMITS
        };
        assert_eq!(
            adjust(&one_size, RATE, FRAME, 0, 0).unwrap().block_frames,
            49
        );
        let two_blocks = Limits {
            maximum_ring_blocks: 2,
            ..LIMITS
        };
        assert_eq!(adjust(&two_blocks, RATE, FRAME, 0, 0).unwrap().blocks, 2);
        assert_eq!(adjust(&LIMITS, RATE, 0, 0, 0), None);
    }

    /// Every adjusted geometry passes the contract, over rates, frame sizes and asked sizes.
    #[test]
    fn every_adjusted_ring_passes_the_contract() {
        let sizes = [
            0,
            1,
            2,
            3,
            47,
            48,
            49,
            100,
            960,
            967,
            1_000,
            4_095,
            4_096,
            7_680,
            8_192,
            16_383,
            16_384,
            16_385,
            32_768,
            65_535,
            65_536,
            65_537,
            u32::MAX,
        ];
        for rate in [4_000, 8_000, 44_100, 48_000, 48_340, 96_000, 192_000] {
            for frame_bytes in [2, 4] {
                for ring in sizes {
                    for block in sizes {
                        let geometry = adjust(&LIMITS, rate, frame_bytes, ring, block).unwrap();
                        assert!(
                            contract_accepts(rate, frame_bytes, geometry),
                            "{rate} {frame_bytes} {ring} {block} -> {geometry:?}"
                        );
                        assert!(geometry.blocks <= MAXIMUM_RING_BLOCKS);
                    }
                }
            }
        }
    }

    fn small_ring() -> Ring {
        Ring::new(Geometry {
            block_frames: 100,
            blocks: 4,
        })
    }

    #[test]
    fn a_stopped_ring_fills_once() {
        let mut ring = small_ring();
        assert_eq!(ring.free_frames(), 400);
        let placement = ring.write(250);
        assert_eq!(
            placement,
            Placement {
                frames: 250,
                first: (0, 250),
                second: 0
            }
        );
        assert_eq!(ring.free_frames(), 150);
        let placement = ring.write(500);
        assert_eq!(
            placement,
            Placement {
                frames: 150,
                first: (250, 150),
                second: 0
            }
        );
        assert_eq!(ring.free_frames(), 0);
        assert_eq!(ring.write(1).frames, 0);
    }

    #[test]
    fn a_full_ring_plays_without_silence() {
        let mut ring = small_ring();
        ring.write(400);
        ring.start();
        assert_eq!(ring.free_frames(), 0);
        assert_eq!(
            ring.engine_at(1),
            Finished {
                first_slot: 0,
                count: 1
            }
        );
        assert_eq!(ring.position(), (100, 0));
        // Block 0's slot is free again, and a write wraps into it.
        assert_eq!(ring.free_frames(), 100);
        assert_eq!(
            ring.write(100),
            Placement {
                frames: 100,
                first: (0, 100),
                second: 0
            }
        );
        assert_eq!(
            ring.engine_at(3),
            Finished {
                first_slot: 1,
                count: 2
            }
        );
        assert_eq!(ring.position(), (300, 0));
        assert_eq!(
            ring.engine_at(0),
            Finished {
                first_slot: 3,
                count: 1
            }
        );
        assert_eq!(
            ring.engine_at(1),
            Finished {
                first_slot: 0,
                count: 1
            }
        );
        assert_eq!(ring.position(), (500, 0));
    }

    #[test]
    fn a_late_client_counts_silence() {
        let mut ring = small_ring();
        ring.write(150);
        ring.start();
        // Block 0 is the client's; block 1 holds 50 of its frames when it enters flight.
        ring.engine_at(1);
        assert_eq!(ring.position(), (100, 0));
        // A write now cannot reach block 1, which is in flight: it starts at block 2.
        assert_eq!(
            ring.write(10),
            Placement {
                frames: 10,
                first: (200, 10),
                second: 0
            }
        );
        ring.engine_at(2);
        assert_eq!(ring.position(), (150, 50));
        ring.engine_at(3);
        assert_eq!(ring.position(), (160, 140));
        // Nothing written: whole blocks of silence, the ring looping.
        ring.engine_at(1);
        assert_eq!(ring.position(), (160, 340));
        let (played, silence) = ring.position();
        assert_eq!(played + silence, 5 * 100);
    }

    #[test]
    fn a_write_wraps_in_two_runs() {
        let mut ring = small_ring();
        ring.write(400);
        ring.start();
        ring.engine_at(3);
        // Blocks 0 to 2 are free: 300 frames from slot 0.
        assert_eq!(ring.free_frames(), 300);
        ring.write(250);
        ring.engine_at(1);
        // Blocks 3 and 0 finished; block 1 is in flight. The free run is slots 250 to 399, then
        // block 0 again: 250 frames, wrapping.
        assert_eq!(ring.free_frames(), 250);
        let placement = ring.write(200);
        assert_eq!(
            placement,
            Placement {
                frames: 200,
                first: (250, 150),
                second: 50
            }
        );
        let mut wrapping = small_ring();
        wrapping.write(350);
        wrapping.start();
        wrapping.engine_at(2);
        assert_eq!(
            wrapping.write(100),
            Placement {
                frames: 100,
                first: (350, 50),
                second: 50
            }
        );
    }

    #[test]
    fn start_zeroes_the_counters_and_stop_empties_the_ring() {
        let mut ring = small_ring();
        ring.start();
        assert!(ring.is_running());
        ring.engine_at(2);
        assert_eq!(ring.position(), (0, 200));
        ring.stop();
        assert!(!ring.is_running());
        assert_eq!(ring.position(), (0, 200));
        assert_eq!(ring.free_frames(), 400);
        assert_eq!(ring.engine_at(1).count, 0);
        ring.write(100);
        ring.start();
        assert_eq!(ring.position(), (0, 0));
        ring.engine_at(1);
        assert_eq!(ring.position(), (100, 0));
    }

    #[test]
    fn the_same_slot_and_a_bad_slot_finish_nothing() {
        let mut ring = small_ring();
        ring.start();
        assert_eq!(ring.engine_at(0).count, 0);
        assert_eq!(ring.engine_at(4).count, 0);
        assert_eq!(ring.position(), (0, 0));
    }

    #[test]
    fn counters_hold_at_the_ceiling() {
        assert_eq!(saturate(MAXIMUM_COUNT + 1), MAXIMUM_COUNT);
        assert_eq!(saturate(5), 5);
        assert_eq!(MAXIMUM_COUNT, i64::MAX as u64);
    }
}
