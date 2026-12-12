//! **The part of the DMA engine the driver uses**: one channel walking a looping chain of
//! descriptors, one per block of the ring, each moving the block's frames to the converter's
//! sample port one 32-bit frame at a time, paced by the converter's handshake.
//!
//! The engine is a Synopsys `DesignWare AXI DMA` controller (`snps,axi-dma-1.01a` in Linux's
//! `jh7110.dtsi`, which binds `starfive,jh7110-axi-dma`), at `0x1605_0000`. The manual names it
//! (`DW_DMAC`) and gives its clocks and resets but not its registers. The offsets, fields and
//! descriptor layout here follow Zephyr's `drivers/dma/dma_dw_axi.c` (Apache-2.0, commit
//! `ea54424bc5f4`), whose channel configuration word has the layout Linux calls `CFG2` and uses
//! for the JH7110 (`use_cfg2`), a fact read in Linux's `dw-axi-dmac-platform.c`. Zephyr defines no
//! address-increment bits; their positions are facts from Linux's `dw-axi-dmac.h`.
//!
//! Name: provisional. Considered: `axi_dma` (names the bus, not what the module does).

use crate::converter;

/// The engine's base, `0x1605_0000`: the `DW_DMAC` row of the manual's system memory map, 64 KiB.
///
/// Name: provisional.
pub const BASE_PHYSICAL_ADDRESS: u64 = 0x1605_0000;

/// The binding Linux's `jh7110.dtsi` gives the engine, next to `snps,axi-dma-1.01a`.
///
/// Name: provisional.
pub const COMPATIBLE: &[u8] = b"starfive,jh7110-axi-dma";

/// The engine's channel count, the `dma-channels` property of Linux's `jh7110.dtsi`.
///
/// Name: provisional.
pub const CHANNELS: u32 = 4;

/// The channel the driver uses. The driver assumes it alone drives this engine, so any channel
/// would do; channel 0 is the one every source's examples use.
///
/// Name: provisional.
pub const CHANNEL: u32 = 0;

/// The most items one descriptor moves: the `snps,block-size` property of Linux's `jh7110.dtsi`,
/// tighter than the 22-bit field Zephyr's `BLOCK_TS_MASK` allows.
///
/// Name: provisional.
pub const MAXIMUM_BLOCK_ITEMS: u32 = 65_536;

/// **The global configuration register**, offset `0x10`, Zephyr's `DMA_DW_AXI_CFGREG`.
///
/// Name: provisional.
#[doc(alias = "DMA_DW_AXI_CFGREG")]
pub const CONFIGURATION: usize = 0x10;
/// Bit 0 of [`CONFIGURATION`]: the engine runs. Zephyr's `DMA_DW_AXI_CFG_EN`.
///
/// Name: provisional.
#[doc(alias = "DMA_DW_AXI_CFG_EN")]
pub const CONFIGURATION_ENABLE: u64 = 1;
/// Bit 1 of [`CONFIGURATION`]: the engine raises interrupts. Zephyr's `DMA_DW_AXI_CFG_INT_EN`.
///
/// Name: provisional.
#[doc(alias = "DMA_DW_AXI_CFG_INT_EN")]
pub const CONFIGURATION_INTERRUPT_ENABLE: u64 = 1 << 1;

/// **The channel enable register**, offset `0x18`, Zephyr's `DMA_DW_AXI_CHENREG`. Bit `n` enables
/// channel `n`; a store changes bit `n` only if bit `8 + n`, its write enable, is set too.
///
/// Name: provisional.
#[doc(alias = "DMA_DW_AXI_CHENREG")]
pub const CHANNEL_ENABLE: usize = 0x18;

/// **The engine's reset register**, offset `0x58`, Zephyr's `DMA_DW_AXI_RESETREG`.
///
/// Name: provisional.
#[doc(alias = "DMA_DW_AXI_RESETREG")]
pub const RESET: usize = 0x58;

/// The value for [`CHANNEL_ENABLE`] that enables `channel`: its bit and its write-enable bit.
/// Zephyr's `CH_EN`.
///
/// Name: provisional.
#[doc(alias = "CH_EN")]
#[must_use]
pub const fn channel_enable(channel: u32) -> u64 {
    (1 << (8 + channel)) | (1 << channel)
}

/// The value for [`CHANNEL_ENABLE`] that disables `channel`: its write-enable bit alone.
///
/// Name: provisional.
#[must_use]
pub const fn channel_disable(channel: u32) -> u64 {
    1 << (8 + channel)
}

/// **Whether `channel` still runs**, from a read of [`CHANNEL_ENABLE`]: its enable bit, which the
/// engine clears once a disabled channel has finished its last burst and gone idle. Linux's
/// `dma_chan_terminate_all` polls the same bit (`BIT(chan->id) << DMAC_CHAN_EN_SHIFT`, shift 0)
/// after its disable store.
///
/// Name: provisional.
#[must_use]
pub const fn channel_is_enabled(channel_enable_word: u64, channel: u32) -> bool {
    channel_enable_word & (1 << channel) != 0
}

/// **How long a halt waits for the channel to go idle**, in microseconds: the 50,000 Linux's
/// `dma_chan_terminate_all` gives `readl_poll_timeout_atomic` before it warns that the channel
/// failed to stop.
///
/// Name: provisional.
pub const IDLE_WAIT_MICROSECONDS: u64 = 50_000;

/// The first channel's registers start at `0x100`, and each channel's at `0x100` past the one
/// before. Zephyr's `DMA_DW_AXI_CHAN_OFFSET`.
const fn channel_register(channel: u32, offset: usize) -> usize {
    0x100 + 0x100 * channel as usize + offset
}

/// **`channel`'s source address**, Linux's `CH_SAR` at channel offset `0x000`: the address the
/// engine reads its next item from, which moves through a block as the engine reads it.
///
/// Name: provisional.
#[doc(alias = "CH_SAR")]
#[must_use]
pub const fn channel_source_physical_address(channel: u32) -> usize {
    channel_register(channel, 0x000)
}

/// **`channel`'s configuration word**, Zephyr's `DMA_DW_AXI_CH_CFG`, 64 bits.
///
/// Name: provisional.
#[doc(alias = "DMA_DW_AXI_CH_CFG")]
#[must_use]
pub const fn channel_configuration(channel: u32) -> usize {
    channel_register(channel, 0x20)
}

/// **`channel`'s link pointer**, Zephyr's `DMA_DW_AXI_CH_LLP`: where the engine fetches the next
/// descriptor from.
///
/// Name: provisional.
#[doc(alias = "DMA_DW_AXI_CH_LLP")]
#[must_use]
pub const fn channel_link_pointer(channel: u32) -> usize {
    channel_register(channel, 0x28)
}

/// **`channel`'s interrupt status enable**, Zephyr's `DMA_DW_AXI_CH_INTSTATUS_ENABLEREG`: which
/// events the status register records.
///
/// Name: provisional.
#[doc(alias = "DMA_DW_AXI_CH_INTSTATUS_ENABLEREG")]
#[must_use]
pub const fn channel_interrupt_status_enable(channel: u32) -> usize {
    channel_register(channel, 0x80)
}

/// **`channel`'s interrupt status**, Zephyr's `DMA_DW_AXI_CH_INTSTATUS`.
///
/// Name: provisional.
#[doc(alias = "DMA_DW_AXI_CH_INTSTATUS")]
#[must_use]
pub const fn channel_interrupt_status(channel: u32) -> usize {
    channel_register(channel, 0x88)
}

/// **`channel`'s interrupt signal enable**, Zephyr's `DMA_DW_AXI_CH_INTSIGNAL_ENABLEREG`: which
/// recorded events raise the interrupt line.
///
/// Name: provisional.
#[doc(alias = "DMA_DW_AXI_CH_INTSIGNAL_ENABLEREG")]
#[must_use]
pub const fn channel_interrupt_signal_enable(channel: u32) -> usize {
    channel_register(channel, 0x90)
}

/// **`channel`'s interrupt clear**, Zephyr's `DMA_DW_AXI_CH_INTCLEARREG`: a set bit clears that
/// status bit.
///
/// Name: provisional.
#[doc(alias = "DMA_DW_AXI_CH_INTCLEARREG")]
#[must_use]
pub const fn channel_interrupt_clear(channel: u32) -> usize {
    channel_register(channel, 0x98)
}

/// Interrupt bit 0: a block finished. Zephyr's `DMA_DW_AXI_IRQ_BLOCK_TFR`.
///
/// Name: provisional.
#[doc(alias = "DMA_DW_AXI_IRQ_BLOCK_TFR")]
pub const INTERRUPT_BLOCK_DONE: u64 = 1;

/// Every error interrupt bit, 14:5 and 21:16. Zephyr's `DMA_DW_AXI_IRQ_ALL_ERR`.
///
/// Name: provisional.
#[doc(alias = "DMA_DW_AXI_IRQ_ALL_ERR")]
pub const INTERRUPT_ERRORS: u64 = (0x3ff << 5) | (0x3f << 16);

/// Bits 1:0 and 3:2 of the channel configuration word, source and destination multi-block type;
/// 3 is a linked list of descriptors. Zephyr's `MULTI_BLK_LLI`.
const CONFIGURATION_LINKED_LIST: u64 = 3 | 3 << 2;
/// Bits 16:11: the destination's handshake. Zephyr's `DMA_DW_AXI_CFG_DST_PER`.
const CONFIGURATION_DESTINATION_HANDSHAKE_SHIFT: u32 = 11;
/// Bits 34:32: transfer type and flow controller; 1 is memory to peripheral with the engine
/// counting. Zephyr's `M2P_DMAC`. Bit 36, the destination's handshake select, stays 0: hardware.
const CONFIGURATION_MEMORY_TO_PERIPHERAL: u64 = 1 << 32;

/// **The channel configuration word for playback**: a linked list of descriptors, memory to the
/// converter with the engine counting, the converter's hardware handshake, priority 0.
///
/// Name: provisional.
#[must_use]
pub const fn playback_configuration() -> u64 {
    CONFIGURATION_LINKED_LIST
        | (converter::DIRECT_MEMORY_ACCESS_HANDSHAKE as u64)
            << CONFIGURATION_DESTINATION_HANDSHAKE_SHIFT
        | CONFIGURATION_MEMORY_TO_PERIPHERAL
}

/// Descriptor control bit 6: the destination address stays fixed. Linux's `CH_CTL_L_DST_INC`
/// with its value `DWAXIDMAC_CH_CTL_L_NOINC`; bit 4, the source's, stays 0, which increments.
const CONTROL_DESTINATION_FIXED: u64 = 1 << 6;
/// Bits 10:8 and 13:11, source and destination item width; 2 is 32 bits.
const CONTROL_WIDTH_32_BITS: u64 = 2 << 8 | 2 << 11;
/// Bits 17:14 and 21:18, source and destination burst length; 3 is 16 items, the
/// `snps,axi-max-burst-len` of Linux's `jh7110.dtsi` and the `maxburst` Linux's converter driver
/// asks for. Zephyr's `DMA_DW_AXI_GET_MSIZE`.
const CONTROL_BURST_16_ITEMS: u64 = 3 << 14 | 3 << 18;
/// Bit 58: interrupt when this block finishes. Zephyr's `DMA_DW_AXI_CTL_IOC_BLK_TFR`.
const CONTROL_INTERRUPT_ON_BLOCK: u64 = 1 << 58;

/// Bit 63 of a descriptor's control word: the descriptor holds a block to move. The engine clears
/// it in memory when it finishes the block, and the driver sets it again before the chain comes
/// round. Zephyr's `DMA_DW_AXI_CTL_LLI_VALID`.
///
/// Name: provisional.
#[doc(alias = "DMA_DW_AXI_CTL_LLI_VALID")]
pub const CONTROL_DESCRIPTOR_VALID: u64 = 1 << 63;

/// The control word of every playback descriptor: 32-bit items from incrementing memory to the
/// fixed port, in bursts of 16, an interrupt per block, valid, and never last, since the chain
/// loops.
///
/// Name: provisional.
pub const PLAYBACK_CONTROL: u64 = CONTROL_DESTINATION_FIXED
    | CONTROL_WIDTH_32_BITS
    | CONTROL_BURST_16_ITEMS
    | CONTROL_INTERRUPT_ON_BLOCK
    | CONTROL_DESCRIPTOR_VALID;

/// A descriptor's size and alignment in bytes. Zephyr's `struct dma_lli`, `__aligned(64)`.
///
/// Name: provisional.
pub const DESCRIPTOR_BYTES: u64 = 64;

/// Offset in a descriptor of its control word, the word the driver rewrites to make a played
/// descriptor valid again.
///
/// Name: provisional.
pub const DESCRIPTOR_CONTROL_OFFSET_BYTES: u64 = 32;

/// **One descriptor, as eight little-endian 64-bit words**: source, destination, items minus one,
/// next descriptor, control, and three words the engine writes back. Zephyr's `struct dma_lli`.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Descriptor {
    /// Physical address of the block's first frame.
    pub source: u64,
    /// Physical address the frames go to.
    pub destination: u64,
    /// Items in the block, from 1 to [`MAXIMUM_BLOCK_ITEMS`].
    pub items: u32,
    /// Physical address of the next descriptor.
    pub next: u64,
    /// The control word.
    pub control: u64,
}

impl Descriptor {
    /// The descriptor as the engine reads it. The engine counts items from 0, so the count word
    /// holds one less than [`Descriptor::items`].
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn words(&self) -> [u64; 8] {
        [
            self.source,
            self.destination,
            (self.items - 1) as u64,
            self.next,
            self.control,
            0,
            0,
            0,
        ]
    }
}

/// **Whether `length` bytes at `physical_address` lie wholly inside the region** of `size` bytes
/// at `base`: `base <= physical_address` and `physical_address + length <= base + size`. A range
/// or a region whose end wraps `u64` is refused, so a wrapping region can only over-refuse, the
/// safe direction. Total: it never panics. The `an_accepted_range_lies_inside_the_region` proof
/// covers every input.
pub(crate) const fn range_in_region(
    base: u64,
    size: u64,
    physical_address: u64,
    length: u64,
) -> bool {
    match (physical_address.checked_add(length), base.checked_add(size)) {
        (Some(end), Some(limit)) => physical_address >= base && end <= limit,
        _ => false,
    }
}

/// Why a chain cannot be built.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChainError {
    /// Fewer than two blocks: the engine would replay the block the driver is refilling.
    TooFewBlocks,
    /// A block of no frames, or more than [`MAXIMUM_BLOCK_ITEMS`].
    BlockSize,
    /// The descriptors are not 64-byte aligned, or the ring not 4-byte aligned.
    NotAligned,
    /// The descriptors or the ring leave the DMA region, or the two overlap.
    OutsideRegion,
}

/// **The looping chain**: `blocks` descriptors at `descriptors`, descriptor `i` moving block `i`
/// of the ring at `ring` to the converter's sample port and linking to descriptor `i + 1`, the
/// last linking to the first. Every source and descriptor address it hands the engine lies in the
/// DMA region it was built for, which is how the driver keeps its DMA reads inside its own region;
/// the one destination is the converter's sample port.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoopingChain {
    descriptors: u64,
    ring: u64,
    block_frames: u32,
    blocks: u32,
}

impl LoopingChain {
    /// The chain over a ring of `blocks` blocks of `block_frames` 32-bit frames at `ring`, its
    /// descriptors at `descriptors`, both in the DMA region of `region_size` bytes at
    /// `region_base`.
    ///
    /// # Errors
    ///
    /// [`ChainError`] for the first rule the arguments break, in its variants' order.
    ///
    /// Name: provisional.
    pub fn new(
        region_base: u64,
        region_size: u64,
        descriptors: u64,
        ring: u64,
        block_frames: u32,
        blocks: u32,
    ) -> Result<Self, ChainError> {
        if blocks < 2 {
            return Err(ChainError::TooFewBlocks);
        }
        if block_frames == 0 || block_frames > MAXIMUM_BLOCK_ITEMS {
            return Err(ChainError::BlockSize);
        }
        if !descriptors.is_multiple_of(DESCRIPTOR_BYTES) || !ring.is_multiple_of(4) {
            return Err(ChainError::NotAligned);
        }
        let descriptor_bytes = u64::from(blocks) * DESCRIPTOR_BYTES;
        let ring_bytes = u64::from(blocks) * u64::from(block_frames) * 4;
        let apart = descriptors
            .checked_add(descriptor_bytes)
            .is_some_and(|end| end <= ring)
            || ring
                .checked_add(ring_bytes)
                .is_some_and(|end| end <= descriptors);
        if !apart
            || !range_in_region(
                region_base,
                region_size,
                descriptors,
                descriptor_bytes,
            )
            || !range_in_region(
                region_base,
                region_size,
                ring,
                ring_bytes,
            )
        {
            return Err(ChainError::OutsideRegion);
        }
        Ok(Self {
            descriptors,
            ring,
            block_frames,
            blocks,
        })
    }

    /// The physical address of descriptor `index`, which the driver also stores in the
    /// channel's link pointer to start at block 0.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn descriptor_physical_address(&self, index: u32) -> u64 {
        self.descriptors + (index % self.blocks) as u64 * DESCRIPTOR_BYTES
    }

    /// The physical address of block `index`'s first frame.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn block_physical_address(&self, index: u32) -> u64 {
        self.ring + (index % self.blocks) as u64 * self.block_frames as u64 * 4
    }

    /// Descriptor `index`, valid, as the driver writes it before starting.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn descriptor(&self, index: u32) -> Descriptor {
        Descriptor {
            source: self.block_physical_address(index),
            destination: converter::BASE_PHYSICAL_ADDRESS + converter::SAMPLE_PORT as u64,
            items: self.block_frames,
            next: self.descriptor_physical_address(index + 1),
            control: PLAYBACK_CONTROL,
        }
    }

    /// **The block whose descriptor sits at `link_pointer`**, the value of the channel's link
    /// pointer, with its six low bits (the master select) ignored; `None` for an address outside
    /// the chain. Linux reads this register only with the channel stopped, at a block's interrupt,
    /// and takes it as the next descriptor's address, so mid-chain it may name the block after the
    /// one playing. A driver should not count from it; logged beside
    /// [`LoopingChain::block_in_flight`]'s reading, it lets a board run tell which reading holds.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn block_at(&self, link_pointer: u64) -> Option<u32> {
        let physical_address = link_pointer & !(DESCRIPTOR_BYTES - 1);
        if physical_address < self.descriptors {
            return None;
        }
        let index = (physical_address - self.descriptors) / DESCRIPTOR_BYTES;
        if index < self.blocks as u64 {
            Some(index as u32)
        } else {
            None
        }
    }

    /// **The block the engine is reading**, from `source_physical_address`, the value of the
    /// channel's source address ([`channel_source_physical_address`]); `None` for an address
    /// outside the ring.
    ///
    /// An address inside block `i` past its first frame is block `i`. An address on the boundary
    /// between two blocks is the earlier of them: the engine may have read the last frame of the
    /// earlier block without yet writing back its descriptor and fetching the next, so that block
    /// counts as finished only once the engine has read past the boundary. The ring's start is
    /// block 0, since the engine has fetched descriptor 0 and read nothing of it, and so the last
    /// block has finished, its descriptor written back before the fetch. The ring's end is the last
    /// block. A block's finish is so seen up to one poll late and never early.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn block_in_flight(&self, source_physical_address: u64) -> Option<u32> {
        let block_bytes = self.block_frames as u64 * 4;
        let ring_bytes = self.blocks as u64 * block_bytes;
        if source_physical_address < self.ring || source_physical_address > self.ring + ring_bytes {
            return None;
        }
        let offset = source_physical_address - self.ring;
        if offset == 0 {
            return Some(0);
        }
        Some(((offset - 1) / block_bytes) as u32)
    }

    /// The stores that start the engine at block 0, in order: the engine on, the channel's
    /// configuration, its link pointer, the block and error interrupts recorded and signaled,
    /// then the channel enabled. Each is a byte offset from [`BASE_PHYSICAL_ADDRESS`] and a 64-bit
    /// value. The descriptors must already be in memory.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn start(&self) -> [(usize, u64); 6] {
        let interrupts = INTERRUPT_BLOCK_DONE | INTERRUPT_ERRORS;
        [
            (
                CONFIGURATION,
                CONFIGURATION_ENABLE | CONFIGURATION_INTERRUPT_ENABLE,
            ),
            (channel_configuration(CHANNEL), playback_configuration()),
            (
                channel_link_pointer(CHANNEL),
                self.descriptor_physical_address(0),
            ),
            (channel_interrupt_status_enable(CHANNEL), interrupts),
            (channel_interrupt_signal_enable(CHANNEL), interrupts),
            (CHANNEL_ENABLE, channel_enable(CHANNEL)),
        ]
    }

    /// The store that halts the channel. The driver makes it once a block has finished since the
    /// `STOP`, as the contract's `STOP` asks, and then waits for [`channel_is_enabled`] to read
    /// false before it touches the ring or the descriptors.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn stop(&self) -> (usize, u64) {
        (CHANNEL_ENABLE, channel_disable(CHANNEL))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGION: u64 = 0x8000_0000;
    const REGION_BYTES: u64 = 0x2_0000;

    fn chain() -> LoopingChain {
        // The contract's example geometry: eight blocks of 960 frames.
        LoopingChain::new(REGION, REGION_BYTES, REGION, REGION + 0x1000, 960, 8).unwrap()
    }

    #[test]
    fn register_offsets_follow_zephyr() {
        assert_eq!(channel_configuration(0), 0x120);
        assert_eq!(channel_link_pointer(0), 0x128);
        assert_eq!(channel_interrupt_status_enable(0), 0x180);
        assert_eq!(channel_interrupt_status(0), 0x188);
        assert_eq!(channel_interrupt_signal_enable(0), 0x190);
        assert_eq!(channel_interrupt_clear(0), 0x198);
        assert_eq!(channel_configuration(3), 0x420);
        assert_eq!(channel_enable(0), 0x101);
        assert_eq!(channel_enable(3), 0x808);
        assert_eq!(channel_disable(2), 0x400);
        assert_eq!(INTERRUPT_ERRORS, 0x003f_7fe0);
        assert_eq!(CONFIGURATION_ENABLE | CONFIGURATION_INTERRUPT_ENABLE, 0b11);
    }

    #[test]
    fn the_start_stores_enable_the_engine_and_every_interrupt() {
        let stores = chain().start();
        assert_eq!(stores[0], (CONFIGURATION, 0b11));
        assert_eq!(stores[3], (channel_interrupt_status_enable(0), 0x003f_7fe1));
        assert_eq!(stores[4], (channel_interrupt_signal_enable(0), 0x003f_7fe1));
        assert_eq!(stores[5], (CHANNEL_ENABLE, 0x101));
    }

    #[test]
    fn configuration_word_fields() {
        let word = playback_configuration();
        assert_eq!(word & 0b11, 3);
        assert_eq!((word >> 2) & 0b11, 3);
        assert_eq!((word >> 4) & 0x3f, 0);
        assert_eq!((word >> 11) & 0x3f, 22);
        assert_eq!((word >> 32) & 0b111, 1);
        assert_eq!((word >> 36) & 1, 0);
        assert_eq!((word >> 47) & 0x1f, 0);
    }

    #[test]
    fn control_word_fields() {
        let word = PLAYBACK_CONTROL;
        assert_eq!((word >> 4) & 1, 0);
        assert_eq!((word >> 6) & 1, 1);
        assert_eq!((word >> 8) & 0b111, 2);
        assert_eq!((word >> 11) & 0b111, 2);
        assert_eq!((word >> 14) & 0xf, 3);
        assert_eq!((word >> 18) & 0xf, 3);
        assert_eq!((word >> 58) & 1, 1);
        assert_eq!((word >> 62) & 1, 0);
        assert_eq!((word >> 63) & 1, 1);
    }

    #[test]
    fn descriptors_loop_over_the_ring() {
        let chain = chain();
        let first = chain.descriptor(0);
        assert_eq!(first.source, REGION + 0x1000);
        assert_eq!(first.destination, 0x100b_0000);
        assert_eq!(first.next, REGION + 64);
        assert_eq!(first.words()[2], 959);
        assert_eq!(first.words()[4], PLAYBACK_CONTROL);
        let last = chain.descriptor(7);
        assert_eq!(last.source, REGION + 0x1000 + 7 * 960 * 4);
        assert_eq!(last.next, REGION);
        for index in 0..8 {
            assert_eq!(
                chain.block_at(chain.descriptor_physical_address(index)),
                Some(index)
            );
            assert_eq!(
                chain.block_at(chain.descriptor_physical_address(index) | 0x3f),
                Some(index)
            );
        }
        assert_eq!(chain.block_at(REGION + 8 * 64), None);
        assert_eq!(chain.block_at(REGION - 64), None);
        let start = chain.start();
        assert_eq!(start[2], (0x128, REGION));
        assert_eq!(start[5], (0x18, 0x101));
        assert_eq!(chain.stop(), (0x18, 0x100));
    }

    #[test]
    fn the_source_physical_address_names_the_block_being_read() {
        let chain = chain();
        let ring = REGION + 0x1000;
        let block = 960 * 4;
        // Nothing read of descriptor 0 yet: block 0, so the last block has finished.
        assert_eq!(chain.block_in_flight(ring), Some(0));
        assert_eq!(chain.block_in_flight(ring + 4), Some(0));
        assert_eq!(chain.block_in_flight(ring + block - 4), Some(0));
        // On the boundary, the earlier block: its descriptor may not be written back yet.
        assert_eq!(chain.block_in_flight(ring + block), Some(0));
        assert_eq!(chain.block_in_flight(ring + block + 4), Some(1));
        assert_eq!(chain.block_in_flight(ring + 7 * block + 4), Some(7));
        // The ring's end is the last block, never a wrap to block 0.
        assert_eq!(chain.block_in_flight(ring + 8 * block), Some(7));
        assert_eq!(chain.block_in_flight(ring + 8 * block + 4), None);
        assert_eq!(chain.block_in_flight(ring - 4), None);
        assert_eq!(channel_source_physical_address(0), 0x100);
    }

    #[test]
    fn the_enable_word_says_which_channels_run() {
        assert!(channel_is_enabled(0x101, 0));
        assert!(!channel_is_enabled(0x100, 0));
        assert!(!channel_is_enabled(0x0e, 0));
        assert!(channel_is_enabled(0x0e, 3));
    }

    #[test]
    fn every_engine_physical_address_stays_in_the_region() {
        let chain = chain();
        for index in 0..8 {
            let descriptor = chain.descriptor(index);
            assert!(range_in_region(
                REGION,
                REGION_BYTES,
                descriptor.source,
                960 * 4
            ));
            assert!(range_in_region(
                REGION,
                REGION_BYTES,
                descriptor.next,
                DESCRIPTOR_BYTES
            ));
        }
    }

    #[test]
    fn a_range_is_in_the_region_exactly_when_it_fits() {
        // Exactly the region, and an empty range at its last byte.
        assert!(range_in_region(0x1000, 0x100, 0x1000, 0x100));
        assert!(range_in_region(0x1000, 0x100, 0x1100, 0));
        // One byte below the base, and one byte past the end.
        assert!(!range_in_region(0x1000, 0x100, 0x0fff, 1));
        assert!(!range_in_region(0x1000, 0x100, 0x10ff, 2));
        // A range whose end wraps, which would otherwise compare as small.
        assert!(!range_in_region(0x1000, 0x100, 0x1001, u64::MAX));
        // A region whose end wraps, even to exactly 2^64, refuses every range, even one inside
        // it; a region ending at the last address accepts.
        assert!(!range_in_region(u64::MAX - 0xff, 0x200, u64::MAX - 0xff, 1));
        assert!(!range_in_region(u64::MAX - 0xff, 0x100, u64::MAX - 0xff, 1));
        assert!(range_in_region(u64::MAX - 0x100, 0x100, u64::MAX - 0x100, 0x100));
    }

    #[test]
    fn bad_chains_are_refused() {
        let new = |descriptors, ring, frames, blocks| {
            LoopingChain::new(REGION, REGION_BYTES, descriptors, ring, frames, blocks)
        };
        assert_eq!(
            new(REGION, REGION + 0x1000, 960, 1),
            Err(ChainError::TooFewBlocks)
        );
        assert_eq!(
            new(REGION, REGION + 0x1000, 0, 2),
            Err(ChainError::BlockSize)
        );
        assert_eq!(
            new(REGION, REGION + 0x1000, 65_537, 2),
            Err(ChainError::BlockSize)
        );
        assert_eq!(
            new(REGION + 8, REGION + 0x1000, 960, 2),
            Err(ChainError::NotAligned)
        );
        assert_eq!(
            new(REGION, REGION + 0x1002, 960, 2),
            Err(ChainError::NotAligned)
        );
        // Overlapping: the ring starts inside the descriptors.
        assert_eq!(
            new(REGION, REGION + 64, 960, 2),
            Err(ChainError::OutsideRegion)
        );
        // The ring runs past the region's end.
        assert_eq!(
            new(REGION, REGION + REGION_BYTES - 4, 960, 2),
            Err(ChainError::OutsideRegion)
        );
        // Before the region.
        assert_eq!(
            new(REGION - 0x1000, REGION, 960, 2),
            Err(ChainError::OutsideRegion)
        );
        // The ring first, then the descriptors, is fine.
        assert!(new(REGION + 0x1_0000, REGION, 960, 8).is_ok());
    }
}
