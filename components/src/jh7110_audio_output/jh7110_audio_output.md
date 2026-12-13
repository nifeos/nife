**The JH7110 audio output driver** (milestone 1172 (audio on radon: a tone out of the 3.5 mm
jack, then I2S)): interface 28 (`moho_abi::audio_output`) over the chip's pulse-width-modulation
converter (PWMDAC), fed by the chip's DMA engine from a ring of blocks the engine plays in a
loop. The logic is `jh7110_audio_output`; this file is its windows and serve loop.

It holds only what `kernel/src/user/jh7110_audio_output_service.rs` gives it, where the startup
page says: both devices' register pages, the DMA region (descriptors and ring), the transfer
region it shares with its client and the slots `driver_process_contract::jh7110_audio_output`
lists. The kernel brought up both devices' clocks and resets before the spawn, and passes the
converter's core clock rate in a spawn word.

While playing, the driver polls: every [`POLL_MILLISECONDS`] its timer wakes it, it reads the
channel's source address, counts the blocks the engine has read past, zeroes them, marks their
descriptors valid again and copies a waiting client's frames into the room they left.

The engine's DMA is not confined: the JH7110 has no IOMMU, so the kernel starts this driver
only on the owner's word (§86 (whether an NVMe driver can leave the kernel)), and every address
the driver hands the engine is built inside its DMA region by `LoopingChain`.

# BUGS

- **It polls.** The engine's interrupt is not routed to it; the poll's period bounds how late a
  finished block is seen, and a ring shorter than two periods can underrun while the driver is
  awake.
- **It sets stereo always**, the converter's one mode, as the contract allows ("the nearest
  format it can").
- **`STOP` and `CLOSE` halt at the first poll after the block playing finished**, so up to one
  poll's worth of the next block reaches the converter before the halt.
- **A channel still enabled 50 ms after a halt is answered `InputOutputError`**, and so is
  every `START` until it reads idle, even after the holder closes and opens again.
- **A refused timer arm ends the stream** rather than trying the arm again. Nothing would wake
  the driver for the engine, so it halts and answers `InputOutputError`.
- **One waiting request of the holder at a time.** While a write, stop or close waits, the
  holder's other requests but `POSITION` are refused with `BadState`, which only a holder with
  two threads can meet.
- **A holder that dies holds the driver.** Nothing tells the driver its holder is gone, so no
  other caller can open it until the driver restarts.
- **The engine's error bits are not read.** A refused transfer shows as a position that stops.
- Nothing here has run on a board; the crate's BUGS list what only the board can answer.
