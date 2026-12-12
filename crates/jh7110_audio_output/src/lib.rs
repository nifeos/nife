#![cfg_attr(not(test), no_std)]
//! **Sound out of a `StarFive` JH7110's headphone jack, as pure logic**: what an audio-out driver
//! for the chip computes before it stores anything.
//!
//! - [`converter`]: the pulse-width-modulation digital-to-analog converter (PWMDAC) that drives the
//!   jack: its two registers, its control word, the rate its clocks give, and the pin routing that
//!   sends its two outputs to pads 33 and 34 of the general-purpose input output (GPIO) bank.
//! - [`direct_memory_access`]: the part of the chip's direct memory access (DMA) engine the
//!   driver uses, a Synopsys `DesignWare AXI DMA` controller: one channel, one looping chain of
//!   descriptors over the ring, paced by the converter's handshake.
//! - [`ring`]: the ring's sizes, adjusted to the contract's rules and the engine's limits, and the
//!   accounting of what a client wrote, what played and what played as silence.
//!
//! A driver walks these and stores what they compute. QEMU models neither the PWMDAC nor this DMA
//! engine, so the host tests and the one Kani proof here are the whole of the coverage until a
//! board run.
//!
//! Sources, in the order they were read:
//!
//! 1. The JH7110 technical reference manual (`StarFive` document `JH7110-TRMEN-001`, preliminary
//!    version 2) for every clock word, reset bit and pin-mux field, cited by table number. It holds
//!    no register map for the PWMDAC or the DMA engine.
//! 2. No BSD driver exists for either block; a code search found none, which is a search result
//!    and not proof of absence.
//! 3. Zephyr's `drivers/dma/dma_dw_axi.c` (Apache-2.0, commit `ea54424bc5f4`) for the DMA
//!    engine's register offsets, bit fields and descriptor layout.
//! 4. Linux, for facts only and as a cross-check, never for code: `jh7110.dtsi` and
//!    `jh7110-common.dtsi` for the bases, the handshake number and the engine's limits;
//!    `sound/soc/starfive/jh7110_pwmdac.c` for the converter's two registers, which no other
//!    source describes; and `drivers/dma/dw-axi-dmac/` for which configuration layout the JH7110's
//!    engine uses.

//! # BUGS
//!
//! - Nothing here has run on a board. Only a board can answer which half of a stereo word is
//!   left, how deep the converter's queue is, whether a zero sample is silence (it is only if
//!   [`converter::CONTROL_INVERT_MOST_SIGNIFICANT_BIT`] does what its name says), and which block
//!   the engine's source-address and link-pointer registers name mid-chain
//!   ([`direct_memory_access::LoopingChain::block_in_flight`] and
//!   [`direct_memory_access::LoopingChain::block_at`]; a driver can log both on a board).
//! - [`ring::Ring::engine_at`] cannot see an engine that lapped the whole ring between two block
//!   interrupts; it counts none of those blocks.
//! - A client's frames may land in the block after the one in flight just as the engine fetches
//!   its descriptor at a block's end; whether the engine reads the block's frames before or after
//!   the copy is a race the ring does not close.
//! - The chain assumes no cache maintenance: it takes the engine's reads and write-backs to be
//!   coherent with the processors' caches. Linux's `jh7110.dtsi` marks no device of the chip
//!   `dma-noncoherent`, but no source describes this engine's path. A driver can check it on a
//!   board: count the descriptors it sees with the valid bit the engine's write-back clears, and
//!   listen for clean audio. The chip's processors have no cache-block management instructions
//!   (Zicbom), so a driver could not clean or invalidate a line by address in any case.
//! - The converter's register meanings come from one GPL driver alone, read for facts.
//! - The pads' bias and drive strength are left as the boot firmware set them.
//!
//! Name: provisional.

pub mod converter;
pub mod direct_memory_access;
pub mod ring;

// Machine-checked proofs (Kani), behind `#[cfg(kani)]` so an ordinary build never sees them.
#[cfg(kani)]
mod verification;
